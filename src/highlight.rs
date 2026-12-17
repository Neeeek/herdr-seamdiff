//! Syntax highlighting on a background thread (syntect with bat's syntaxes).

use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use std::thread;

use ratatui::style::{Color, Modifier};
use syntect::easy::HighlightLines;
use syntect::highlighting::{
    Color as SColor, FontStyle, ScopeSelectors, StyleModifier, Theme, ThemeItem, ThemeSettings,
};
use syntect::parsing::{SyntaxReference, SyntaxSet};

use crate::model::Side;
use crate::theme::{EDITOR_BG, EDITOR_FG, SYNTAX};

const MAX_LINES: usize = 50_000;
const MAX_LINE_LEN: usize = 8_000;

/// A colored range of one line, in bytes.
#[derive(Clone, Copy, Debug)]
pub struct HlSpan {
    pub start: usize,
    pub end: usize,
    pub fg: Color,
    pub modifier: Modifier,
}

pub type Highlighted = Vec<Vec<HlSpan>>;

pub struct Job {
    pub file: usize,
    pub side: Side,
    pub generation: u64,
    pub path: String,
    pub lines: Arc<Vec<String>>,
}

pub struct Done {
    pub file: usize,
    pub side: Side,
    pub generation: u64,
    pub result: Option<Highlighted>,
}

fn scolor(c: Color) -> SColor {
    match c {
        Color::Rgb(r, g, b) => SColor { r, g, b, a: 0xff },
        _ => SColor::WHITE,
    }
}

fn theme() -> Theme {
    let mut scopes = Vec::new();
    for &(sel, fg, italic, bold) in SYNTAX {
        let Ok(scope) = ScopeSelectors::from_str(sel) else {
            continue;
        };
        let mut fs = FontStyle::empty();
        if italic {
            fs |= FontStyle::ITALIC;
        }
        if bold {
            fs |= FontStyle::BOLD;
        }
        scopes.push(ThemeItem {
            scope,
            style: StyleModifier {
                foreground: Some(SColor {
                    r: (fg >> 16) as u8,
                    g: (fg >> 8) as u8,
                    b: fg as u8,
                    a: 0xff,
                }),
                background: None,
                font_style: Some(fs),
            },
        });
    }
    Theme {
        name: Some("seamdiff-dark".into()),
        author: None,
        settings: ThemeSettings {
            foreground: Some(scolor(EDITOR_FG)),
            background: Some(scolor(EDITOR_BG)),
            ..ThemeSettings::default()
        },
        scopes,
    }
}

fn find_syntax<'a>(
    ss: &'a SyntaxSet,
    path: &str,
    first_line: Option<&str>,
) -> Option<&'a SyntaxReference> {
    let p = Path::new(path);
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or(path);
    let ext = p.extension().and_then(|e| e.to_str());
    let by_alias = |s: &str| match s {
        "kts" => ss.find_syntax_by_extension("kt"),
        "mts" | "cts" => ss.find_syntax_by_extension("ts"),
        "mjs" | "cjs" => ss.find_syntax_by_extension("js"),
        "gradle" => ss.find_syntax_by_extension("groovy"),
        _ => None,
    };
    ext.and_then(|e| ss.find_syntax_by_extension(e).or_else(|| by_alias(e)))
        .or_else(|| ss.find_syntax_by_extension(name))
        .or_else(|| {
            (name.starts_with("Dockerfile"))
                .then(|| ss.find_syntax_by_name("Dockerfile"))
                .flatten()
        })
        .or_else(|| first_line.and_then(|l| ss.find_syntax_by_first_line(l)))
        .filter(|s| s.name != "Plain Text")
}

fn highlight(ss: &SyntaxSet, theme: &Theme, path: &str, lines: &[String]) -> Option<Highlighted> {
    if lines.is_empty() || lines.len() > MAX_LINES {
        return None;
    }
    let syntax = find_syntax(ss, path, lines.first().map(String::as_str))?;
    let mut h = HighlightLines::new(syntax, theme);
    let mut out = Vec::with_capacity(lines.len());
    let mut buf = String::new();
    for line in lines {
        if line.len() > MAX_LINE_LEN {
            out.push(Vec::new());
            continue;
        }
        buf.clear();
        buf.push_str(line);
        buf.push('\n');
        let Ok(ranges) = h.highlight_line(&buf, ss) else {
            out.push(Vec::new());
            continue;
        };
        let mut spans = Vec::with_capacity(ranges.len());
        let mut at = 0;
        for (style, text) in ranges {
            let start = at;
            at += text.len();
            let end = at.min(line.len());
            if end <= start {
                continue;
            }
            let mut modifier = Modifier::empty();
            if style.font_style.contains(FontStyle::BOLD) {
                modifier |= Modifier::BOLD;
            }
            if style.font_style.contains(FontStyle::ITALIC) {
                modifier |= Modifier::ITALIC;
            }
            let fg = Color::Rgb(style.foreground.r, style.foreground.g, style.foreground.b);
            spans.push(HlSpan {
                start,
                end,
                fg,
                modifier,
            });
        }
        out.push(spans);
    }
    Some(out)
}

/// Starts the highlighting thread. Newer jobs run first, so the file on
/// screen is colored before the ones queued earlier.
pub fn spawn<M: Send + 'static>(
    jobs: Receiver<Job>,
    done: Sender<M>,
    wrap: impl Fn(Done) -> M + Send + 'static,
) {
    thread::Builder::new()
        .name("highlight".into())
        .spawn(move || {
            let ss = two_face::syntax::extra_newlines();
            let theme = theme();
            let mut stack: Vec<Job> = Vec::new();
            loop {
                if stack.is_empty() {
                    match jobs.recv() {
                        Ok(j) => stack.push(j),
                        Err(_) => return,
                    }
                }
                stack.extend(jobs.try_iter());
                let job = stack.pop().unwrap();
                let result = highlight(&ss, &theme, &job.path, &job.lines);
                let msg = Done {
                    file: job.file,
                    side: job.side,
                    generation: job.generation,
                    result,
                };
                if done.send(wrap(msg)).is_err() {
                    return;
                }
            }
        })
        .expect("failed to start the highlighting thread");
}
