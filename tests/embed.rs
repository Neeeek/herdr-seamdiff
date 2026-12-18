//! `seamdiff embed`, as Claude Code drives it: the test plays the host. It
//! reads the socket path and the frames from stdout, sends events to the
//! socket, and compares the frames with the ones kept in `tests/snapshots/`
//! (text and backgrounds, as in `snapshots.rs`).
//!
//! A frame is only sent when the screen changes, and syntax highlighting
//! changes it later on its own, in colors of text alone. So after each event
//! the test waits for a frame whose text or backgrounds differ from the last
//! one it took, and every event it sends changes them.

mod common;

use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus, Stdio};
use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use common::*;
use serde_json::{Value, json};

/// How long anything may take before the test fails: generous, for slow CI
/// machines; a passing test waits far less.
const PATIENCE: Duration = Duration::from_secs(20);

/// The host's word for its terminal's own color.
const DEFAULT_COLOR: u32 = 0x0100_0000;

/// One frame: its size and, for each cell, the character and background.
#[derive(Clone, PartialEq)]
struct Frame {
    width: usize,
    height: usize,
    cells: Vec<(char, u32)>,
}

impl Frame {
    fn parse(line: &str) -> Frame {
        let mut parts = line.splitn(4, ' ');
        assert_eq!(parts.next(), Some("F"), "not a frame: {line:.40}");
        let width: usize = parts.next().unwrap().parse().unwrap();
        let height: usize = parts.next().unwrap().parse().unwrap();
        let bytes = base64_decode(parts.next().unwrap_or(""));
        assert_eq!(
            bytes.len(),
            width * height * 12,
            "cells of a {width}x{height} frame"
        );
        let n = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap());
        let cells = bytes
            .chunks(12)
            .map(|c| (char::from_u32(n(&c[..4])).unwrap(), n(&c[8..])))
            .collect();
        Frame {
            width,
            height,
            cells,
        }
    }

    /// The text, then the backgrounds as one mark a cell and a legend.
    fn show(&self) -> String {
        let mut out = String::new();
        for row in self.cells.chunks(self.width) {
            let line: String = row.iter().map(|c| c.0).collect();
            out.push_str(line.trim_end());
            out.push('\n');
        }
        let marks: Vec<char> = ('a'..='z').chain('A'..='Z').chain('0'..='9').collect();
        let mut colors: Vec<u32> = Vec::new();
        out.push_str("--- backgrounds\n");
        for row in self.cells.chunks(self.width) {
            for &(_, bg) in row {
                let i = colors.iter().position(|&c| c == bg).unwrap_or_else(|| {
                    colors.push(bg);
                    colors.len() - 1
                });
                out.push(marks.get(i).copied().unwrap_or('?'));
            }
            out.push('\n');
        }
        out.push_str("--- legend\n");
        for (i, c) in colors.iter().enumerate() {
            let m = marks.get(i).copied().unwrap_or('?');
            match *c {
                DEFAULT_COLOR => writeln!(out, "{m} default").unwrap(),
                c => writeln!(out, "{m} #{c:06x}").unwrap(),
            }
        }
        out
    }
}

fn base64_decode(s: &str) -> Vec<u8> {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    for quad in s.as_bytes().chunks(4) {
        let mut n = 0u32;
        let mut pad = 0;
        for &b in quad {
            n <<= 6;
            match b {
                b'=' => pad += 1,
                b => n |= ABC.iter().position(|&a| a == b).expect("base64") as u32,
            }
        }
        out.extend(&n.to_be_bytes()[1..4 - pad]);
    }
    out
}

/// What the viewer printed on stdout after its socket line.
enum Line {
    Frame(Frame),
    Hide,
}

/// The viewer, started as Claude Code starts it.
struct Host {
    child: Child,
    lines: Receiver<String>,
    socket: PathBuf,
    /// The last frame taken.
    shown: Option<Frame>,
}

impl Host {
    fn start(dir: &Path, args: &[&str], size: &str) -> Host {
        let mut child = clean(env!("CARGO_BIN_EXE_seamdiff"), &root())
            .current_dir(dir)
            .arg("embed")
            .args(args)
            .args(["--size", size])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("seamdiff runs");
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { return };
                if tx.send(line).is_err() {
                    return;
                }
            }
        });
        let mut host = Host {
            child,
            lines,
            socket: PathBuf::new(),
            shown: None,
        };
        let first = host.line().expect("a socket line");
        host.socket = PathBuf::from(first.strip_prefix("S ").expect("`S <path>` first"));
        host
    }

    /// The next line on stdout, or `None` once it is closed.
    fn line(&mut self) -> Option<String> {
        match self.lines.recv_timeout(PATIENCE) {
            Ok(line) => Some(line),
            Err(RecvTimeoutError::Disconnected) => None,
            Err(RecvTimeoutError::Timeout) => panic!("nothing on stdout for {PATIENCE:?}"),
        }
    }

    fn next(&mut self) -> Line {
        let line = self.line().expect("stdout open");
        match line.as_str() {
            "Q" => Line::Hide,
            l if l.starts_with("F ") => Line::Frame(Frame::parse(l)),
            l => panic!("unexpected line: {l:.60}"),
        }
    }

    /// The next frame that shows something new, as text.
    fn frame(&mut self) -> String {
        loop {
            match self.next() {
                Line::Frame(f) if self.shown.as_ref() != Some(&f) => {
                    let shown = f.show();
                    self.shown = Some(f);
                    return shown;
                }
                Line::Frame(_) => {}
                Line::Hide => panic!("hidden while a frame was awaited"),
            }
        }
    }

    /// The first new frame that `wanted` accepts: for a step that shows
    /// something on its way (opening a repository says so first).
    fn frame_where(&mut self, wanted: impl Fn(&str) -> bool) -> String {
        loop {
            let f = self.frame();
            if wanted(&f) {
                return f;
            }
        }
    }

    /// Waits for the viewer to ask to be hidden.
    fn hidden(&mut self) {
        loop {
            if let Line::Hide = self.next() {
                return;
            }
        }
    }

    /// Posts `body` to the socket as Claude Code does, and returns the
    /// status line of the answer.
    fn post(&self, body: &[u8]) -> String {
        let mut s = UnixStream::connect(&self.socket).expect("the socket takes connections");
        s.set_read_timeout(Some(PATIENCE)).unwrap();
        write!(
            s,
            "POST / HTTP/1.1\r\nHost: seamdiff\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .unwrap();
        s.write_all(body).unwrap();
        let mut answer = String::new();
        let _ = s.read_to_string(&mut answer);
        answer.lines().next().unwrap_or_default().to_string()
    }

    fn send(&self, events: Value) {
        let status = self.post(events.to_string().as_bytes());
        assert_eq!(status, "HTTP/1.1 204 No Content", "for {events}");
    }

    fn key(&self, key: &str) {
        self.send(json!([{ "type": "key", "key": key }]));
    }

    /// Waits for the program to end on its own.
    fn exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "still running after {PATIENCE:?}"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Host {
    /// Ends the viewer as Claude Code does, so that it cleans up after
    /// itself; one that does not end in time is killed.
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = std::process::Command::new("kill")
                .args(["-TERM", &self.child.id().to_string()])
                .status();
            let deadline = Instant::now() + PATIENCE;
            while let Ok(None) = self.child.try_wait() {
                if Instant::now() > deadline {
                    let _ = self.child.kill();
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
        let _ = self.child.wait();
    }
}

/// The folder the socket is in, which only the viewer's user may enter.
fn socket_dir(host: &Host) -> PathBuf {
    host.socket.parent().unwrap().to_path_buf()
}

#[test]
fn first_frame() {
    let mut host = Host::start(shop(), &[], "120x30");
    let dir = socket_dir(&host);
    let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700, "{}", dir.display());
    insta::assert_snapshot!(host.frame());
}

#[test]
fn keys() {
    let mut host = Host::start(shop(), &[], "120x30");
    host.frame();
    host.key("]");
    host.frame();
    host.key("]");
    insta::assert_snapshot!("keys_cart", host.frame());
    host.key("n");
    insta::assert_snapshot!("keys_n", host.frame());
    // `n` with Shift held is `N`.
    host.send(json!([{ "type": "key", "key": "n", "shift": true }]));
    insta::assert_snapshot!("keys_shift_n", host.frame());
}

#[test]
fn keys_scroll() {
    let mut host = Host::start(long_repo(), &[], "120x30");
    host.frame();
    host.key("pagedown");
    insta::assert_snapshot!("keys_pagedown", host.frame());
    host.key("down");
    insta::assert_snapshot!("keys_down", host.frame());
    host.send(json!([{ "type": "key", "key": "b", "ctrl": true }]));
    insta::assert_snapshot!("keys_ctrl_b", host.frame());
}

#[test]
fn resize() {
    let mut host = Host::start(shop(), &[], "120x30");
    host.frame();
    host.send(json!([{ "type": "size", "columns": 90, "rows": 20 }]));
    insta::assert_snapshot!(host.frame());
    // Sizes past the limits are clamped, not refused.
    host.send(json!([{ "type": "size", "columns": 0, "rows": 0 }]));
    host.frame();
    assert_eq!(
        host.shown.as_ref().map(|f| (f.width, f.height)),
        Some((1, 1))
    );
}

#[test]
fn pointer() {
    let mut host = Host::start(long_repo(), &[], "120x30");
    host.frame();
    host.send(json!([{ "type": "wheeldown", "x": 30, "y": 15 }]));
    insta::assert_snapshot!("pointer_wheel", host.frame());
    host.send(json!([{ "type": "down", "x": 30, "y": 15 }]));
    insta::assert_snapshot!("pointer_click_left", host.frame());
}

#[test]
fn closing_hides_and_keeps_the_review() {
    let mut host = Host::start(shop(), &[], "120x30");
    host.frame();
    host.key("]");
    let before = host.frame();
    host.key("q");
    host.hidden();
    // Shown again, the review is where it was left.
    host.key("]");
    let after = host.frame();
    assert!(before.contains("2/7 files"), "{before}");
    assert!(after.contains("3/7 files"), "{after}");
}

#[test]
fn end_removes_the_socket() {
    let mut host = Host::start(shop(), &[], "120x30");
    host.frame();
    let dir = socket_dir(&host);
    assert!(host.socket.exists());
    host.send(json!([{ "type": "end" }]));
    assert!(host.exit().success());
    assert!(!dir.exists(), "{} is left", dir.display());
}

#[test]
fn a_signal_removes_the_socket() {
    let mut host = Host::start(shop(), &[], "120x30");
    host.frame();
    let dir = socket_dir(&host);
    let pid = host.child.id().to_string();
    let killed = std::process::Command::new("kill")
        .args(["-TERM", &pid])
        .status()
        .unwrap();
    assert!(killed.success());
    host.exit();
    assert!(!dir.exists(), "{} is left", dir.display());
}

#[test]
fn bad_requests_are_refused() {
    let mut host = Host::start(shop(), &[], "120x30");
    host.frame();
    assert_eq!(host.post(b"not json"), "HTTP/1.1 400 Bad Request");
    assert_eq!(
        host.post(b"{\"type\": \"key\"}"),
        "HTTP/1.1 400 Bad Request"
    );
    // Unknown events are skipped; the program goes on.
    host.send(json!([{ "type": "paste", "text": "x" }, { "type": "key", "key": "]" }]));
    assert!(host.frame().contains("2/7 files"));
}

/// A file with characters the host cannot draw in one column.
fn wide_repo() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = root().join("wide");
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        write(&dir, "menu.txt", "tea 3\ncoffee 4\n");
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-q", "-m", "Menu"]);
        write(&dir, "menu.txt", "tea 3\ncoffee 4\n抹茶 5 🍵\ncafé 4\n");
        dir
    })
}

#[test]
fn wide_characters() {
    let mut host = Host::start(wide_repo(), &[], "100x12");
    insta::assert_snapshot!(host.frame());
}

#[test]
fn repository_list() {
    let mut host = Host::start(projects(), &[], "100x16");
    insta::assert_snapshot!("list", host.frame());
    host.key("down");
    insta::assert_snapshot!("list_down", host.frame());
    host.key("return");
    let opened = host.frame_where(|f| f.contains("Working tree"));
    insta::assert_snapshot!("list_opened", opened);
    host.key("b");
    let back = host.frame_where(|f| f.contains("Review which repository?"));
    insta::assert_snapshot!("list_back", back);
}

#[test]
fn no_repository_is_an_error() {
    let dir = root().join("empty");
    std::fs::create_dir_all(&dir).unwrap();
    let mut child = clean(env!("CARGO_BIN_EXE_seamdiff"), &root())
        .current_dir(&dir)
        .arg("embed")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Not `output()`: a viewer that starts after all would never end.
    let deadline = Instant::now() + PATIENCE;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("still running after {PATIENCE:?}");
        }
        thread::sleep(Duration::from_millis(20));
    };
    let mut out = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    let mut err = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut err)
        .unwrap();
    assert!(!status.success());
    assert!(out.is_empty(), "{out}");
    insta::assert_snapshot!(err);
}
