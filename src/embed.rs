//! The viewer drawn by another program (`seamdiff embed`): frames go to
//! stdout, and keys, pointer events and sizes come in over a Unix socket.
//!
//! The first line on stdout is `S <socket path>`. Every frame after it is
//! `F <columns> <rows> <cells>`, the cells being base64 of little-endian u32
//! triplets: character, foreground and background. `Q` says that the person
//! closed the review: the host hides it, and may show it again as it was. The
//! socket takes HTTP `POST` requests whose body is a JSON list of events;
//! `{"type": "end"}` ends the program.

use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};
use serde_json::Value;

use crate::app::Msg;
use crate::render::width;

/// The longest request body read: far more than a burst of keys needs.
const MAX_BODY: usize = 1 << 20;
const MAX_SIZE: (u16, u16) = (512, 256);
/// The host's word for its terminal's own color.
const DEFAULT_COLOR: u32 = 0x0100_0000;

pub struct Screen {
    size: Arc<Mutex<(u16, u16)>>,
    last: String,
    dir: PathBuf,
}

impl Screen {
    /// Listens for events, which go to `tx`, and says where on stdout.
    pub fn start(size: (u16, u16), tx: Sender<Msg>) -> Result<Screen> {
        // A folder only this user can enter: whoever reaches the socket can
        // press keys here.
        let dir = env::temp_dir().join(format!("seamdiff-{}", std::process::id()));
        remove_stale(&dir);
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .with_context(|| format!("cannot create {}", dir.display()))?;
        let path = dir.join("s");
        let listener = UnixListener::bind(&path).context("cannot open a socket")?;
        let size = Arc::new(Mutex::new(clamp(size)));
        // A host that goes away stops this program with a signal.
        use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
        let mut signals = signal_hook::iterator::Signals::new([SIGHUP, SIGTERM, SIGINT])?;
        let stopped = dir.clone();
        thread::spawn(move || {
            if signals.forever().next().is_some() {
                end(&stopped);
            }
        });
        let shared = size.clone();
        let ended = dir.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if serve(stream, &shared, &tx, &ended).is_none() {
                    return;
                }
            }
        });
        let mut out = io::stdout().lock();
        writeln!(out, "S {}", path.display())?;
        out.flush()?;
        Ok(Screen {
            size,
            last: String::new(),
            dir,
        })
    }

    pub fn size(&self) -> (u16, u16) {
        *self.size.lock().unwrap()
    }

    /// Tells the host to put the review out of sight.
    pub fn hide(&mut self) -> Result<()> {
        let mut out = io::stdout().lock();
        out.write_all(b"Q\n")?;
        Ok(out.flush()?)
    }

    pub fn frame(&mut self, draw: impl FnOnce(&mut Buffer)) -> Result<()> {
        let (w, h) = self.size();
        let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
        draw(&mut buf);
        let line = format!("F {w} {h} {}\n", base64(&cells(&buf)));
        if line != self.last {
            let mut out = io::stdout().lock();
            out.write_all(line.as_bytes())?;
            out.flush()?;
            self.last = line;
        }
        Ok(())
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Removes what an earlier process with this id left (one killed outright
/// has no chance to clean up): only a folder of this user's, never a link,
/// and never another user's, which `create` then refuses.
fn remove_stale(dir: &Path) {
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return;
    };
    // SAFETY: geteuid takes nothing and cannot fail.
    let me = unsafe { libc::geteuid() };
    if meta.is_dir() && meta.uid() == me {
        let _ = fs::remove_dir_all(dir);
    }
}

/// Ends the program, leaving no socket behind.
fn end(dir: &Path) -> ! {
    let _ = fs::remove_dir_all(dir);
    std::process::exit(0)
}

fn clamp((w, h): (u16, u16)) -> (u16, u16) {
    (w.clamp(1, MAX_SIZE.0), h.clamp(1, MAX_SIZE.1))
}

/// Takes the events of one request; `None` once nobody listens to them.
fn serve(stream: UnixStream, size: &Mutex<(u16, u16)>, tx: &Sender<Msg>, dir: &Path) -> Option<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let (status, events) = match read_events(&stream) {
        Ok(events) => ("204 No Content", events),
        Err(_) => ("400 Bad Request", Vec::new()),
    };
    let _ = write!(
        &stream,
        "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    for v in &events {
        if v.get("type").and_then(Value::as_str) == Some("end") {
            end(dir);
        }
        let Some(ev) = event(v) else { continue };
        let ev = match ev {
            Event::Resize(w, h) => {
                let (w, h) = clamp((w, h));
                *size.lock().unwrap() = (w, h);
                Event::Resize(w, h)
            }
            ev => ev,
        };
        tx.send(Msg::Input(ev)).ok()?;
    }
    Some(())
}

fn read_events(stream: &UnixStream) -> Result<Vec<Value>> {
    // Headers count against the limit too.
    let mut r = BufReader::new(stream.take(MAX_BODY as u64));
    let mut length = 0;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line)? == 0 {
            bail!("the request ends early");
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse()?;
        }
    }
    if length > MAX_BODY {
        bail!("the request is too long");
    }
    let mut body = vec![0; length];
    r.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}

fn event(v: &Value) -> Option<Event> {
    let held = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
    let mut mods = KeyModifiers::NONE;
    for (name, m) in [
        ("ctrl", KeyModifiers::CONTROL),
        ("shift", KeyModifiers::SHIFT),
        ("meta", KeyModifiers::ALT),
    ] {
        if held(name) {
            mods |= m;
        }
    }
    let n = |k: &str| {
        v.get(k)?
            .as_i64()?
            .clamp(0, u16::MAX as i64)
            .try_into()
            .ok()
    };
    match v.get("type")?.as_str()? {
        "key" => {
            let code = key_code(v.get("key")?.as_str()?, held("shift"))?;
            Some(Event::Key(KeyEvent::new(code, mods)))
        }
        "size" => Some(Event::Resize(n("columns")?, n("rows")?)),
        kind => {
            let left = MouseButton::Left;
            let kind = match kind {
                "down" => MouseEventKind::Down(left),
                "drag" => MouseEventKind::Drag(left),
                "up" => MouseEventKind::Up(left),
                "wheelup" => MouseEventKind::ScrollUp,
                "wheeldown" => MouseEventKind::ScrollDown,
                _ => return None,
            };
            Some(Event::Mouse(MouseEvent {
                kind,
                column: n("x")?,
                row: n("y")?,
                modifiers: mods,
            }))
        }
    }
}

fn key_code(name: &str, shift: bool) -> Option<KeyCode> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        let upper = c.to_uppercase().next().filter(|_| shift);
        return Some(KeyCode::Char(upper.unwrap_or(c)));
    }
    Some(match name {
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "return" | "enter" => KeyCode::Enter,
        "escape" => KeyCode::Esc,
        "space" => KeyCode::Char(' '),
        "tab" => KeyCode::Tab,
        "backspace" => KeyCode::Backspace,
        "pageup" => KeyCode::PageUp,
        "pagedown" => KeyCode::PageDown,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        f => KeyCode::F(f.strip_prefix('f')?.parse().ok()?),
    })
}

/// Characters of one column by our measure (`width`) that Claude Code takes for
/// combining, wide or unprintable: one of them in a frame and it draws nothing
/// of it. Found by trying every character of the BMP with Claude Code 2.1.351.
#[rustfmt::skip]
const REFUSED: &[(u32, u32)] = &[
    (0x600, 0x604), (0x6dd, 0x6dd), (0x93b, 0x93b), (0x93e, 0x940), (0x949, 0x94c), (0x980,
    0x980), (0x982, 0x982), (0x9ba, 0x9bb), (0x9bf, 0x9c0), (0x9c5, 0x9cc), (0x9d1, 0x9d6),
    (0xa00, 0xa00), (0xa3a, 0xa3b), (0xa3e, 0xa40), (0xa43, 0xa46), (0xa49, 0xa4a), (0xa52,
    0xa57), (0xa62, 0xa63), (0xa80, 0xa80), (0xaba, 0xabb), (0xabe, 0xac0), (0xac6, 0xac6),
    (0xac9, 0xacc), (0xad1, 0xad7), (0xb00, 0xb00), (0xb02, 0xb02), (0xb3a, 0xb3b), (0xb40,
    0xb40), (0xb45, 0xb4c), (0xb51, 0xb52), (0xb80, 0xb81), (0xbba, 0xbbc), (0xbbf, 0xbbf),
    (0xbc1, 0xbcc), (0xbd1, 0xbd6), (0xbe2, 0xbe3), (0xc01, 0xc02), (0xc3a, 0xc3b), (0xc41,
    0xc45), (0xc49, 0xc49), (0xc51, 0xc54), (0xc57, 0xc57), (0xc80, 0xc80), (0xc82, 0xc82),
    (0xcba, 0xcbb), (0xcbe, 0xcbe), (0xcc1, 0xcc1), (0xcc3, 0xcc5), (0xcc9, 0xcc9), (0xcd1,
    0xcd4), (0xcd7, 0xcd7), (0xd02, 0xd02), (0xd3a, 0xd3a), (0xd3f, 0xd40), (0xd45, 0xd4c),
    (0x1af1, 0x1aff), (0x20f1, 0x20ff), (0x261d, 0x261d), (0x26f9, 0x26f9), (0x270c,
    0x270d), (0x2d7f, 0x2d7f), (0x2e3a, 0x2e3b), (0x3248, 0x324f), (0xd7c7, 0xd7ca), (0xd7fc, 0xd7ff)
];

/// Whether the host draws `c`. It is measured alone too: a cell may hold a
/// character of no width and the blank it clings to.
fn is_drawn(c: char) -> bool {
    let n = c as u32;
    let after = REFUSED.partition_point(|r| r.0 <= n);
    n < 0x1_0000
        && !c.is_control()
        && width(c.encode_utf8(&mut [0; 4])) == 1
        && !(after > 0 && n <= REFUSED[after - 1].1)
}

/// The cells as the host takes them: one character of one column each, so a
/// wide one (CJK, emoji) becomes `?` and the blank it covers. They have no
/// underline: where one marks an insertion point, the blanks of its line get
/// a thin block at the bottom instead.
fn cells(buf: &Buffer) -> Vec<u8> {
    let color = |c: Color| match c {
        Color::Rgb(r, g, b) => u32::from_be_bytes([0, r, g, b]),
        Color::Black => 0,
        Color::White => 0xff_ffff,
        _ => DEFAULT_COLOR,
    };
    let mut out = Vec::with_capacity(buf.content.len() * 12);
    for cell in &buf.content {
        let s = cell.symbol();
        let c = match s.chars().next() {
            None => ' ',
            Some(c) if width(s) == 1 && is_drawn(c) => c,
            Some(_) => '?',
        };
        let (c, fg) = match c == ' ' && cell.modifier.contains(Modifier::UNDERLINED) {
            true => ('▁', cell.underline_color),
            false => (c, cell.fg),
        };
        for n in [c as u32, color(fg), color(cell.bg)] {
            out.extend(n.to_le_bytes());
        }
    }
    out
}

fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for part in bytes.chunks(3) {
        let b = [0, 1, 2].map(|i| part.get(i).copied().unwrap_or(0) as usize);
        let n = b[0] << 16 | b[1] << 8 | b[2];
        for i in 0..4 {
            out.push(match i <= part.len() {
                true => ABC[n >> (18 - 6 * i) & 63] as char,
                false => '=',
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Style;
    use serde_json::json;

    #[test]
    fn stale_folders() {
        let base = std::env::temp_dir().join(format!("seamdiff-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("old/inside")).unwrap();
        remove_stale(&base.join("old"));
        assert!(!base.join("old").exists());
        // A link is left alone, and so is what it points to.
        fs::create_dir_all(base.join("kept")).unwrap();
        std::os::unix::fs::symlink(base.join("kept"), base.join("link")).unwrap();
        remove_stale(&base.join("link"));
        assert!(base.join("link").exists() && base.join("kept").exists());
        remove_stale(&base.join("missing"));
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn base64_padding() {
        for (s, b) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v")] {
            assert_eq!(base64(s.as_bytes()), b);
        }
    }

    #[test]
    fn cells_are_one_column() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 4, 1));
        buf.set_string(0, 0, "a界b", Style::new().fg(Color::Rgb(1, 2, 3)));
        let cells = cells(&buf);
        let n: Vec<u32> = cells
            .chunks(4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        assert_eq!(n[..3], ['a' as u32, 0x010203, DEFAULT_COLOR]);
        let text: String = n
            .iter()
            .step_by(3)
            .filter_map(|c| char::from_u32(*c))
            .collect();
        assert_eq!(text, "a? b");
    }

    #[test]
    fn refused_characters() {
        let shown = |s: &str| {
            let mut buf = Buffer::empty(Rect::new(0, 0, 1, 1));
            buf.set_string(0, 0, s, Style::new());
            char::from_u32(u32::from_le_bytes(cells(&buf)[..4].try_into().unwrap()))
        };
        for s in ["\u{600}", "\u{602}", "\u{605} ", "\u{93b}", "☝", "⸻"] {
            assert_eq!(shown(s), Some('?'), "{s:?}");
        }
        for s in ["a", "ж", "\u{606}", "▇", "→", "⸼"] {
            assert_eq!(shown(s), s.chars().next());
        }
    }

    #[test]
    fn underlined_blanks_show_a_line() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 2, 1));
        let line = Style::new()
            .add_modifier(Modifier::UNDERLINED)
            .underline_color(Color::Rgb(0, 9, 0));
        buf.set_string(0, 0, "a ", line);
        let cells = cells(&buf);
        let n = |i: usize| u32::from_le_bytes(cells[i * 4..][..4].try_into().unwrap());
        assert_eq!((n(0), n(3), n(4)), ('a' as u32, '▁' as u32, 0x000900));
    }

    #[test]
    fn events() {
        let key = |v| match event(&v) {
            Some(Event::Key(k)) => Some((k.code, k.modifiers)),
            _ => None,
        };
        let none = KeyModifiers::NONE;
        assert_eq!(
            key(json!({"type": "key", "key": "n"})),
            Some((KeyCode::Char('n'), none))
        );
        assert_eq!(
            key(json!({"type": "key", "key": "n", "shift": true})),
            Some((KeyCode::Char('N'), KeyModifiers::SHIFT))
        );
        assert_eq!(
            key(json!({"type": "key", "key": "f7"})),
            Some((KeyCode::F(7), none))
        );
        assert_eq!(key(json!({"type": "key", "key": "insert"})), None);
        assert_eq!(
            event(&json!({"type": "size", "columns": 80, "rows": 24})),
            Some(Event::Resize(80, 24))
        );
    }
}
