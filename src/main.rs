//! seamdiff: a side-by-side diff viewer whose two editors are joined by
//! curved bands instead of filler lines, made to run as a herdr plugin pane.

mod app;
mod dock;
mod embed;
mod git;
mod herdr;
mod highlight;
mod keys;
mod model;
mod picker;
mod render;
mod snapshot;
mod theme;
mod tree;
mod unicode;

use std::env;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use ratatui::DefaultTerminal;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyModifiers,
    MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate};
use ratatui::layout::Rect;
use ratatui::style::Color;

use crate::app::{App, Msg};
use crate::git::{ChangedFile, FileStatus, Repo, Source, Spec};
use crate::picker::{Action, Picker};

const USAGE: &str = "\
seamdiff: side-by-side diff, the two versions joined by curved bands

Usage:
  seamdiff [options]                 HEAD ↔ working tree (incl. untracked files)
  seamdiff [options] <rev>           <rev> ↔ working tree
  seamdiff [options] <a> <b>         <a> ↔ <b>   (also a..b; a...b uses the merge base)
  seamdiff [options] --staged        HEAD ↔ index
  seamdiff [options] --branch        merge base with origin/main ↔ working tree
  seamdiff --files <old> <new>       two files, no git needed
  seamdiff open-pane [args]          open the viewer in a herdr pane (open-pane -h)

Options:
  -C <dir>            run in <dir> instead of the current directory
  --fetch             with --branch: fetch the default branch from origin first
                      (in the background; the local base until it is done)
  -w                  ignore whitespace
  --snapshot <file>   render one frame to .svg, .png, .txt or .cells (text and
                      a map of the backgrounds, for tests) and exit
  --size <W>x<H>      snapshot size in cells (default 200x50)
  --keys \"<k> ...\"    keys to press before the snapshot (n, N, ], [, j, k, tab, w, ...)
                      and pointer events at column,row: click:X,Y, press:X,Y,
                      drag:X,Y, release:X,Y, wheel-down:X,Y, wheel-up:X,Y,
                      wheel-left:X,Y, wheel-right:X,Y (shift- before wheel)
  -h, --help          this text
  -V, --version       version
";

#[derive(Default)]
struct Opts {
    cwd: Option<PathBuf>,
    staged: bool,
    branch: bool,
    fetch: bool,
    ignore_ws: bool,
    files: Option<(PathBuf, PathBuf)>,
    snapshot: Option<PathBuf>,
    size: (u16, u16),
    keys: Vec<String>,
    revs: Vec<String>,
}

fn parse(args: Vec<String>) -> Result<Opts> {
    let mut o = Opts {
        size: (200, 50),
        ..Default::default()
    };
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| it.next().with_context(|| format!("{name} needs a value"));
        match a.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("seamdiff {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "-C" => o.cwd = Some(PathBuf::from(value("-C")?)),
            "--staged" | "--cached" => o.staged = true,
            "--branch" => o.branch = true,
            "--fetch" => o.fetch = true,
            "-w" | "--ignore-whitespace" => o.ignore_ws = true,
            "--files" => {
                let a = value("--files")?;
                let b = value("--files")?;
                o.files = Some((PathBuf::from(a), PathBuf::from(b)));
            }
            "--snapshot" => o.snapshot = Some(PathBuf::from(value("--snapshot")?)),
            "--size" => {
                let s = value("--size")?;
                let (w, h) = s.split_once('x').context("--size expects WxH")?;
                o.size = (w.parse()?, h.parse()?);
            }
            "--keys" => {
                o.keys = value("--keys")?
                    .split_whitespace()
                    .map(String::from)
                    .collect()
            }
            "--" => o.revs.extend(it.by_ref()),
            s if s.starts_with('-') && s.len() > 1 => bail!("unknown option {s}\n\n{USAGE}"),
            _ => o.revs.push(a),
        }
    }
    if o.fetch && !o.branch {
        bail!("--fetch goes with --branch");
    }
    let modes = [
        (o.staged, "--staged"),
        (o.branch, "--branch"),
        (o.files.is_some(), "--files"),
    ];
    let mut given = modes.iter().filter(|m| m.0).map(|m| m.1);
    if let (Some(a), Some(b)) = (given.next(), given.next()) {
        bail!("{a} and {b} do not go together");
    }
    if let Some(mode) = modes.iter().find(|m| m.0).map(|m| m.1)
        && !o.revs.is_empty()
    {
        bail!("{mode} takes no revisions");
    }
    if o.revs.len() > 2 {
        bail!("expected at most two revisions");
    }
    Ok(o)
}

fn main() -> ExitCode {
    let mut args: Vec<String> = env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == dock::RESTORE) {
        dock::restore_ended();
        return ExitCode::SUCCESS;
    }
    if args.first().is_some_and(|a| a == "open-pane") {
        return match herdr::open_pane(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("seamdiff: {e:#}");
                herdr::notify(&format!("{e:#}"));
                ExitCode::FAILURE
            }
        };
    }
    if args.first().is_some_and(|a| a == "embed") {
        return match embed(args.split_off(1)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("seamdiff: {e:#}");
                ExitCode::FAILURE
            }
        };
    }
    // Inside a herdr pane the arguments come from whatever opened it: a JSON
    // list, or from older versions a line split at blanks.
    if let Some(extra) = env::var("SEAMDIFF_ARGV")
        .ok()
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
    {
        args.extend(extra);
    } else if let Ok(extra) = env::var("SEAMDIFF_ARGS") {
        args.extend(extra.split_whitespace().map(String::from));
    }
    // A review docked over other panes puts them back however it ends.
    let dock = dock::Guard::arm();
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("seamdiff: {e:#}");
            drop(dock);
            // A herdr pane closes with its process: keep the message readable.
            if env::var_os("HERDR_PLUGIN_ENTRYPOINT_ID").is_some() {
                eprint!("\nPress Enter to close.");
                let _ = io::stderr().flush();
                let _ = io::stdin().read_line(&mut String::new());
            }
            ExitCode::FAILURE
        }
    }
}

fn run(args: Vec<String>) -> Result<()> {
    let o = parse(args)?;
    let cwd = match (&o.cwd, env::var_os("SEAMDIFF_CWD")) {
        (Some(c), _) => c.clone(),
        (None, Some(c)) => PathBuf::from(c),
        (None, None) => env::current_dir()?,
    };
    let (tx, rx) = mpsc::channel::<Msg>();

    // Opened on a folder outside any repository: choose one first.
    if o.files.is_none()
        && let Some(pick) = herdr::Pick::from_env()
    {
        let mut picker = Picker::new(pick);
        if let Some(path) = &o.snapshot {
            let area = Rect::new(0, 0, o.size.0, o.size.1);
            for k in &o.keys {
                // Drawn before each input, as on screen: clicks find what
                // the frame placed.
                picker.draw(&mut Buffer::empty(area));
                let done = input_events(k)
                    .with_context(|| format!("unknown key {k}"))?
                    .into_iter()
                    .any(|ev| !matches!(picker.handle(ev), Action::None));
                if done {
                    break;
                }
            }
            let mut buf = Buffer::empty(area);
            picker.draw(&mut buf);
            return write_snapshot(&buf, path);
        }
        let mut screen = Screen::Terminal(start_terminal()?);
        spawn_input(tx.clone());
        let result = reviews_from_list(&mut screen, &mut picker, &o, &tx, &rx);
        stop_terminal();
        if result? == Left::Closed {
            herdr::hand_back_focus();
        }
        return Ok(());
    }

    let mut app = open(&o, &cwd, &tx)?;
    if let Some(path) = &o.snapshot {
        return snapshot(&mut app, &rx, path, o.size, &o.keys);
    }
    let mut screen = Screen::Terminal(start_terminal()?);
    spawn_input(tx.clone());
    let result = ui(&mut screen, &mut app, &rx);
    stop_terminal();
    result?;
    herdr::hand_back_focus();
    Ok(())
}

/// `seamdiff embed`: the same review, or repository list, for another program
/// to draw (see `embed.rs`).
fn embed(args: Vec<String>) -> Result<()> {
    let o = match parse(herdr::embed_args(args)) {
        Ok(o) => o,
        // Without the usage text: the host shows this in a line or two.
        Err(e) => bail!("{}", e.to_string().lines().next().unwrap_or_default()),
    };
    let here = env::current_dir()?;
    // No shell has read these arguments, so `~` is still to be expanded.
    let cwd = match &o.cwd {
        Some(d) => here.join(herdr::expand_tilde(&d.to_string_lossy())),
        None => here,
    };
    if !cwd.is_dir() {
        bail!("not a directory: {}", cwd.display());
    }
    let (tx, rx) = mpsc::channel::<Msg>();
    if o.files.is_none() && Repo::discover(&cwd).is_err() {
        let flags = [
            (o.staged, "--staged"),
            (o.branch, "--branch"),
            (o.ignore_ws, "-w"),
        ];
        let what = flags.iter().filter(|f| f.0).map(|f| f.1.to_string());
        let pick = herdr::Pick::embedded(cwd, what.collect(), o.fetch)?;
        let mut picker = Picker::new(pick);
        let mut screen = Screen::Embedded(embed::Screen::start(o.size, tx.clone())?);
        reviews_from_list(&mut screen, &mut picker, &o, &tx, &rx)?;
    } else {
        let mut app = open(&o, &cwd, &tx)?;
        let mut screen = Screen::Embedded(embed::Screen::start(o.size, tx.clone())?);
        ui(&mut screen, &mut app, &rx)?;
    }
    Ok(())
}

/// How the repository list, or a review opened from it, was left.
#[derive(PartialEq)]
enum Left {
    Closed,
    /// For the review of the chosen repository, open in another pane.
    Elsewhere,
}

/// The repository list and the reviews opened from it, one after another,
/// until one of them is closed.
fn reviews_from_list(
    screen: &mut Screen,
    picker: &mut Picker,
    o: &Opts,
    tx: &Sender<Msg>,
    rx: &Receiver<Msg>,
) -> Result<Left> {
    loop {
        let mut app = match choose(screen, picker, o, tx, rx)? {
            Chosen::Review(app) => app,
            Chosen::Left(left) => return Ok(left),
        };
        app.from_list = true;
        ui(screen, &mut app, rx)?;
        if !app.back {
            return Ok(Left::Closed);
        }
        picker.come_back();
    }
}

enum Chosen {
    Review(Box<App>),
    Left(Left),
}

/// The picker on screen until a repository is chosen and its review loads.
fn choose(
    screen: &mut Screen,
    picker: &mut Picker,
    o: &Opts,
    tx: &Sender<Msg>,
    rx: &Receiver<Msg>,
) -> Result<Chosen> {
    let first_line = |e: anyhow::Error| {
        format!("{e:#}")
            .lines()
            .next()
            .unwrap_or_default()
            .to_string()
    };
    loop {
        screen.frame(|buf| picker.draw(buf))?;
        let Msg::Input(ev) = rx.recv()? else {
            continue;
        };
        let chosen = match picker.handle(ev) {
            Action::None => continue,
            Action::Quit if screen.hide()? => continue,
            Action::Quit => return Ok(Chosen::Left(Left::Closed)),
            Action::Open(dir) => dir,
        };
        // The repository's top folder, as open-pane names reviews.
        let root = match Repo::discover(&chosen) {
            Ok(r) => r.root,
            Err(e) => {
                picker.say(first_line(e));
                continue;
            }
        };
        if picker.pick.go_to_open_review(&root) {
            return Ok(Chosen::Left(Left::Elsewhere));
        }
        picker.say(format!("Opening {}…", picker.name(picker.selected())));
        screen.frame(|buf| picker.draw(buf))?;
        match open(o, &root, tx) {
            Ok(app) => {
                picker.pick.become_review(&root);
                return Ok(Chosen::Review(Box::new(app)));
            }
            Err(e) => picker.say(first_line(e)),
        }
    }
}

/// Loads the review of `cwd` that the options ask for.
fn open(o: &Opts, cwd: &Path, tx: &Sender<Msg>) -> Result<App> {
    let (repo, spec, files) = if let Some((a, b)) = &o.files {
        let spec = Spec {
            left: Source::File(cwd.join(a)),
            right: Source::File(cwd.join(b)),
            list_args: vec![],
            include_untracked: false,
        };
        let name = b.file_name().map_or_else(
            || b.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let file = ChangedFile {
            path: name.clone(),
            old_path: name,
            status: FileStatus::Modified,
        };
        (None, spec, vec![file])
    } else {
        let repo = Repo::discover(cwd)?;
        let spec = repo.spec(&o.revs, o.staged, o.branch)?;
        let files = repo.changes(&spec)?;
        (Some(repo), spec, files)
    };

    let (jobs_tx, jobs_rx) = mpsc::channel();
    static NEXT_ID: AtomicU64 = AtomicU64::new(0);
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    highlight::spawn(jobs_rx, tx.clone(), move |d| Msg::Highlight(id, d));
    let mut app = App::new(id, repo, spec, files, o.ignore_ws, jobs_tx, tx.clone());
    app.branch = o.branch;
    if o.fetch {
        app.start_fetch();
    }
    Ok(app)
}

fn start_terminal() -> Result<DefaultTerminal> {
    let terminal = ratatui::try_init().context("cannot start the terminal UI")?;
    if let Err(e) = execute!(io::stdout(), EnableMouseCapture) {
        ratatui::restore();
        return Err(e.into());
    }
    Ok(terminal)
}

fn stop_terminal() {
    let _ = execute!(io::stdout(), DisableMouseCapture);
    ratatui::restore();
}

/// Terminal events go to the main loop as messages.
fn spawn_input(tx: Sender<Msg>) {
    thread::spawn(move || {
        while let Ok(ev) = event::read() {
            if tx.send(Msg::Input(ev)).is_err() {
                break;
            }
        }
    });
}

/// Where the viewer draws.
enum Screen {
    Terminal(DefaultTerminal),
    Embedded(embed::Screen),
}

impl Screen {
    fn size(&self) -> Result<(u16, u16)> {
        Ok(match self {
            Screen::Terminal(t) => {
                let size = t.size()?;
                (size.width, size.height)
            }
            Screen::Embedded(s) => s.size(),
        })
    }

    /// Closed by the person: true where the review stays, out of sight, for
    /// the host to show again as it was left.
    fn hide(&mut self) -> Result<bool> {
        match self {
            Screen::Terminal(_) => Ok(false),
            Screen::Embedded(s) => s.hide().map(|()| true),
        }
    }

    fn frame(&mut self, draw: impl FnOnce(&mut Buffer)) -> Result<()> {
        match self {
            Screen::Terminal(t) => {
                execute!(io::stdout(), BeginSynchronizedUpdate)?;
                t.draw(|f| {
                    draw(f.buffer_mut());
                    if *NO_UNDERLINE_COLOR {
                        plain_underlines(f.buffer_mut());
                    }
                })?;
                execute!(io::stdout(), EndSynchronizedUpdate)?;
                Ok(())
            }
            Screen::Embedded(s) => s.frame(draw),
        }
    }
}

/// Terminal.app has no underline colors: it reads the code for one,
/// `58;2;r;g;b`, as separate codes, and its 2 is faint text, which then stays
/// on every cell drawn after it in that frame.
static NO_UNDERLINE_COLOR: LazyLock<bool> =
    LazyLock::new(|| env::var_os("TERM_PROGRAM").is_some_and(|t| t == "Apple_Terminal"));

/// Underlines without their own color: a line under text takes the text's
/// color, and one under a blank cell the color it was meant to have.
fn plain_underlines(buf: &mut Buffer) {
    for cell in buf.content.iter_mut() {
        if cell.underline_color != Color::Reset {
            if cell.symbol() == " " {
                cell.fg = cell.underline_color;
            }
            cell.underline_color = Color::Reset;
        }
    }
}

/// The review on screen until it is closed, or left for the repository list.
fn ui(screen: &mut Screen, app: &mut App, rx: &Receiver<Msg>) -> Result<()> {
    let (w, h) = screen.size()?;
    app.start(Rect::new(0, 0, w, h));
    loop {
        screen.frame(|buf| render::draw(app, buf))?;
        // Wait for input, or for the status message to run out.
        let msg = match app.flash_until {
            Some(t) => match rx.recv_timeout(t.saturating_duration_since(Instant::now())) {
                Ok(msg) => Some(msg),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => bail!("input channel closed"),
            },
            None => Some(rx.recv()?),
        };
        if let Some(msg) = msg {
            dispatch(app, msg);
            // Coalesce bursts (wheel scrolling, key repeat) into one
            // frame; what comes after leaving is for the list.
            while !(app.quit || app.back)
                && let Ok(msg) = rx.try_recv()
            {
                dispatch(app, msg);
            }
        }
        app.expire_flash();
        if app.quit && screen.hide()? {
            app.quit = false;
        }
        if app.quit || app.back {
            return Ok(());
        }
    }
}

fn dispatch(app: &mut App, msg: Msg) {
    match msg {
        Msg::Input(ev) => app.handle(ev),
        Msg::Highlight(id, done) if id == app.id => app.apply_highlight(done),
        Msg::Fetched(id, result) if id == app.id => app.apply_fetch(result),
        // For a review left since.
        Msg::Highlight(..) | Msg::Fetched(..) => {}
    }
}

/// For snapshots: waits for a `--fetch` to finish.
fn wait_fetch(app: &mut App, rx: &Receiver<Msg>) {
    let deadline = Instant::now() + Duration::from_secs(70);
    while app.fetch == app::Fetch::Running {
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        match rx.recv_timeout(deadline - now) {
            Ok(m) => dispatch(app, m),
            Err(_) => return,
        }
    }
}

// ---------------------------------------------------------------------------
// Snapshots
// ---------------------------------------------------------------------------

/// What one word of `--keys` stands for: a key, or pointer events at a cell
/// (`click:X,Y` is a press and a release there).
fn input_events(word: &str) -> Option<Vec<Event>> {
    let Some((kind, at)) = word.split_once(':') else {
        return key_event(word).map(|k| vec![Event::Key(k)]);
    };
    let (x, y) = at.split_once(',')?;
    let (column, row) = (x.parse().ok()?, y.parse().ok()?);
    let (kind, modifiers) = match kind.strip_prefix("shift-") {
        Some(k) => (k, KeyModifiers::SHIFT),
        None => (kind, KeyModifiers::NONE),
    };
    let at = |kind| {
        Event::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers,
        })
    };
    let left = MouseButton::Left;
    Some(match kind {
        "click" => vec![at(MouseEventKind::Down(left)), at(MouseEventKind::Up(left))],
        "press" => vec![at(MouseEventKind::Down(left))],
        "drag" => vec![at(MouseEventKind::Drag(left))],
        "release" => vec![at(MouseEventKind::Up(left))],
        "wheel-down" => vec![at(MouseEventKind::ScrollDown)],
        "wheel-up" => vec![at(MouseEventKind::ScrollUp)],
        "wheel-left" => vec![at(MouseEventKind::ScrollLeft)],
        "wheel-right" => vec![at(MouseEventKind::ScrollRight)],
        _ => return None,
    })
}

fn key_event(name: &str) -> Option<KeyEvent> {
    let (code, mods) = match name {
        "tab" => (KeyCode::Tab, KeyModifiers::NONE),
        "enter" => (KeyCode::Enter, KeyModifiers::NONE),
        "esc" => (KeyCode::Esc, KeyModifiers::NONE),
        "up" => (KeyCode::Up, KeyModifiers::NONE),
        "down" => (KeyCode::Down, KeyModifiers::NONE),
        "left" => (KeyCode::Left, KeyModifiers::NONE),
        "right" => (KeyCode::Right, KeyModifiers::NONE),
        "pgdn" => (KeyCode::PageDown, KeyModifiers::NONE),
        "pgup" => (KeyCode::PageUp, KeyModifiers::NONE),
        "space" => (KeyCode::Char(' '), KeyModifiers::NONE),
        "f7" => (KeyCode::F(7), KeyModifiers::NONE),
        s if s.starts_with("c-") && s.len() == 3 => {
            (KeyCode::Char(s.chars().nth(2)?), KeyModifiers::CONTROL)
        }
        s if s.chars().count() == 1 => {
            let c = s.chars().next()?;
            let m = if c.is_uppercase() {
                KeyModifiers::SHIFT
            } else {
                KeyModifiers::NONE
            };
            (KeyCode::Char(c), m)
        }
        _ => return None,
    };
    Some(KeyEvent::new(code, mods))
}

/// Waits until the file on screen is highlighted (or a short timeout).
fn wait_highlight(app: &mut App, rx: &Receiver<Msg>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let ready = app.view().is_none_or(|v| v.hl_pending == 0);
        let now = Instant::now();
        if ready || now >= deadline {
            return;
        }
        match rx.recv_timeout(deadline - now) {
            Ok(m) => dispatch(app, m),
            Err(_) => return,
        }
    }
}

fn snapshot(
    app: &mut App,
    rx: &Receiver<Msg>,
    path: &Path,
    (w, h): (u16, u16),
    keys: &[String],
) -> Result<()> {
    let area = Rect::new(0, 0, w, h);
    app.start(area);
    wait_fetch(app, rx);
    wait_highlight(app, rx);
    for k in keys {
        // Drawn before each input, as on screen: clicks find the buttons
        // where the frame placed them.
        render::draw(app, &mut Buffer::empty(area));
        for ev in input_events(k).with_context(|| format!("unknown key {k}"))? {
            app.handle(ev);
        }
        wait_highlight(app, rx);
    }
    let mut buf = Buffer::empty(area);
    render::draw(app, &mut buf);
    write_snapshot(&buf, path)
}

fn write_snapshot(buf: &Buffer, path: &Path) -> Result<()> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("svg");
    match ext {
        "png" => std::fs::write(path, snapshot::to_png(buf))?,
        "txt" => std::fs::write(path, snapshot::to_text(buf))?,
        "cells" => std::fs::write(path, snapshot::to_cells(buf))?,
        _ => std::fs::write(path, snapshot::to_svg(buf))?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_that_do_not_go_together() {
        let parse = |s: &str| parse(s.split_whitespace().map(String::from).collect());
        for ok in [
            "",
            "main",
            "a b",
            "a...b",
            "--staged",
            "--branch --fetch",
            "--files x y",
            "-- -x",
        ] {
            assert!(parse(ok).is_ok(), "{ok}");
        }
        for (bad, message) in [
            ("a b c", "expected at most two revisions"),
            (
                "--staged --branch",
                "--staged and --branch do not go together",
            ),
            (
                "--files x y --staged",
                "--staged and --files do not go together",
            ),
            ("--staged main", "--staged takes no revisions"),
            ("--branch -- main", "--branch takes no revisions"),
            ("--files x y main", "--files takes no revisions"),
        ] {
            let e = parse(bad).err().map(|e| e.to_string());
            assert_eq!(e.as_deref(), Some(message), "{bad}");
        }
    }

    #[test]
    fn input_words() {
        let mouse = |w: &str| match input_events(w).unwrap().as_slice() {
            [Event::Mouse(m)] => (m.kind, m.column, m.row, m.modifiers),
            other => panic!("{w}: {other:?}"),
        };
        assert_eq!(
            mouse("wheel-down:3,4"),
            (MouseEventKind::ScrollDown, 3, 4, KeyModifiers::NONE)
        );
        assert_eq!(
            mouse("shift-wheel-up:0,9"),
            (MouseEventKind::ScrollUp, 0, 9, KeyModifiers::SHIFT)
        );
        assert_eq!(mouse("drag:7,1").0, MouseEventKind::Drag(MouseButton::Left));
        assert_eq!(input_events("click:1,2").unwrap().len(), 2);
        assert!(matches!(
            input_events("n").unwrap().as_slice(),
            [Event::Key(k)] if k.code == KeyCode::Char('n')
        ));
        for bad in ["click:1", "click:a,2", "tap:1,2", "nope"] {
            assert!(input_events(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn plain_underlines_drop_their_color() {
        use ratatui::buffer::Buffer;
        use ratatui::layout::Rect;
        use ratatui::style::{Color, Modifier, Style};
        let mut buf = Buffer::empty(Rect::new(0, 0, 3, 1));
        let line = Color::Rgb(1, 2, 3);
        let style = Style::new()
            .fg(Color::Rgb(9, 9, 9))
            .add_modifier(Modifier::UNDERLINED)
            .underline_color(line);
        buf.set_string(0, 0, "a ", style);
        super::plain_underlines(&mut buf);
        let (a, blank) = (&buf[(0, 0)], &buf[(1, 0)]);
        assert_eq!(
            (a.fg, a.underline_color),
            (Color::Rgb(9, 9, 9), Color::Reset)
        );
        assert_eq!((blank.fg, blank.underline_color), (line, Color::Reset));
        assert!(a.modifier.contains(Modifier::UNDERLINED));
        assert_eq!(buf[(2, 0)].underline_color, Color::Reset);
    }

    /// Claude Code and herdr read the version from files of their own, and
    /// the install downloads the release that Cargo.toml names.
    #[test]
    fn one_version_everywhere() {
        let version = env!("CARGO_PKG_VERSION");
        let herdr = include_str!("../herdr-plugin.toml");
        assert!(herdr.contains(&format!("\nversion = \"{version}\"\n")));
        let claude: serde_json::Value =
            serde_json::from_str(include_str!("../.claude-plugin/plugin.json")).unwrap();
        assert_eq!(claude["version"], version);
    }
}
