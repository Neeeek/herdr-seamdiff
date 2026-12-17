//! seamdiff: a side-by-side diff viewer whose two editors are joined by
//! curved bands instead of filler lines, made to run as a herdr plugin pane.

mod app;
mod dock;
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
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use ratatui::DefaultTerminal;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyModifiers,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate};
use ratatui::layout::Rect;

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
  --snapshot <file>   render one frame to .svg, .png or .txt and exit
  --size <W>x<H>      snapshot size in cells (default 200x50)
  --keys \"<k> ...\"    keys to press before the snapshot (n, N, ], [, j, k, tab, w, ...)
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
            for k in &o.keys {
                let ev = key_event(k).with_context(|| format!("unknown key {k}"))?;
                if !matches!(picker.handle(Event::Key(ev)), Action::None) {
                    break;
                }
            }
            let mut buf = Buffer::empty(Rect::new(0, 0, o.size.0, o.size.1));
            picker.draw(&mut buf);
            return write_snapshot(&buf, path);
        }
        let mut terminal = start_terminal()?;
        spawn_input(tx.clone());
        return match choose(&mut terminal, &mut picker, &o, &tx, &rx) {
            Ok(Chosen::Review(app)) => ui(terminal, *app, &rx),
            Ok(Chosen::Closed) => {
                stop_terminal();
                herdr::hand_back_focus();
                Ok(())
            }
            // Gone to the review of that repository, open elsewhere.
            Ok(Chosen::Elsewhere) => {
                stop_terminal();
                Ok(())
            }
            Err(e) => {
                stop_terminal();
                Err(e)
            }
        };
    }

    let mut app = open(&o, &cwd, &tx)?;
    if let Some(path) = &o.snapshot {
        return snapshot(&mut app, &rx, path, o.size, &o.keys);
    }
    let terminal = start_terminal()?;
    spawn_input(tx.clone());
    ui(terminal, app, &rx)
}

enum Chosen {
    Review(Box<App>),
    Closed,
    Elsewhere,
}

/// The picker on screen until a repository is chosen and its review loads.
fn choose(
    terminal: &mut DefaultTerminal,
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
        frame(terminal, |buf| picker.draw(buf))?;
        let Msg::Input(ev) = rx.recv()? else {
            continue;
        };
        let chosen = match picker.handle(ev) {
            Action::None => continue,
            Action::Quit => return Ok(Chosen::Closed),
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
            return Ok(Chosen::Elsewhere);
        }
        picker.say(format!("Opening {}…", picker.name(picker.selected())));
        frame(terminal, |buf| picker.draw(buf))?;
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
    highlight::spawn(jobs_rx, tx.clone(), Msg::Highlight);
    let mut app = App::new(repo, spec, files, o.ignore_ws, jobs_tx, tx.clone());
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

fn frame(terminal: &mut DefaultTerminal, draw: impl FnOnce(&mut Buffer)) -> Result<()> {
    execute!(io::stdout(), BeginSynchronizedUpdate)?;
    terminal.draw(|f| draw(f.buffer_mut()))?;
    execute!(io::stdout(), EndSynchronizedUpdate)?;
    Ok(())
}

/// The review on screen until it quits.
fn ui(mut terminal: DefaultTerminal, mut app: App, rx: &Receiver<Msg>) -> Result<()> {
    let result = (|| -> Result<()> {
        let size = terminal.size()?;
        app.start(Rect::new(0, 0, size.width, size.height));
        loop {
            frame(&mut terminal, |buf| render::draw(&mut app, buf))?;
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
                dispatch(&mut app, msg);
                // Coalesce bursts (wheel scrolling, key repeat) into one frame.
                for msg in rx.try_iter() {
                    dispatch(&mut app, msg);
                }
            }
            app.expire_flash();
            if app.quit {
                return Ok(());
            }
        }
    })();
    stop_terminal();
    if result.is_ok() {
        herdr::hand_back_focus();
    }
    result
}

fn dispatch(app: &mut App, msg: Msg) {
    match msg {
        Msg::Input(ev) => app.handle(ev),
        Msg::Highlight(done) => app.apply_highlight(done),
        Msg::Fetched(result) => app.apply_fetch(result),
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
        let ev = key_event(k).with_context(|| format!("unknown key {k}"))?;
        app.handle(Event::Key(ev));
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
        _ => std::fs::write(path, snapshot::to_svg(buf))?,
    }
    Ok(())
}
