//! Calls to herdr: its command line and its socket.

use std::env;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use super::config::xdg;
use crate::unicode;

pub(super) fn plugin_id() -> String {
    env::var("HERDR_PLUGIN_ID").unwrap_or_else(|_| "seamdiff".into())
}

pub(super) fn herdr_bin() -> String {
    env::var("HERDR_BIN_PATH").unwrap_or_else(|_| "herdr".into())
}

/// Runs a herdr CLI command and returns its JSON answer.
pub(super) fn call(args: &[&str]) -> Result<Value> {
    let out = Command::new(herdr_bin())
        .args(args)
        .output()
        .context("failed to run herdr")?;
    if !out.status.success() {
        bail!(
            "herdr {}: {}{}",
            args.iter().take(3).copied().collect::<Vec<_>>().join(" "),
            String::from_utf8_lossy(&out.stderr).trim(),
            String::from_utf8_lossy(&out.stdout).trim()
        );
    }
    Ok(serde_json::from_slice(&out.stdout).unwrap_or(Value::Null))
}

/// Calls a socket API method directly, for what the CLI does not offer
/// (moving a tab, exporting a layout, moving a pane between tabs).
pub(crate) fn api(method: &str, params: Value) -> Result<Value> {
    let path = socket_path().context("cannot tell where the herdr socket is")?;
    let mut sock = UnixStream::connect(&path).context("cannot reach the herdr socket")?;
    sock.set_read_timeout(Some(Duration::from_secs(5)))?;
    let req = json!({ "id": "seamdiff", "method": method, "params": params });
    writeln!(sock, "{req}")?;
    let mut line = String::new();
    BufReader::new(&sock).read_line(&mut line)?;
    let answer: Value = serde_json::from_str(&line).context("bad answer from herdr")?;
    if let Some(err) = answer.get("error") {
        bail!("herdr {method}: {err}");
    }
    Ok(answer)
}

/// herdr's socket: given to its panes, else in its config folder.
fn socket_path() -> Option<PathBuf> {
    env::var_os("HERDR_SOCKET_PATH")
        .map(PathBuf::from)
        .or_else(|| Some(xdg("XDG_CONFIG_HOME", ".config")?.join("herdr/herdr.sock")))
}

/// Sends a socket API request without waiting for the answer.
pub(crate) fn api_no_wait(method: &str, params: Value) -> Result<()> {
    let path = socket_path().context("cannot tell where the herdr socket is")?;
    let mut sock = UnixStream::connect(&path).context("cannot reach the herdr socket")?;
    let req = json!({ "id": "seamdiff", "method": method, "params": params });
    writeln!(sock, "{req}")?;
    Ok(())
}

/// Shows a herdr notification; actions have no terminal to print to.
pub fn notify(body: &str) {
    let _ = Command::new(herdr_bin())
        .args([
            "notification",
            "show",
            "SeamDiff",
            "--body",
            &unicode::clean(&one_line(body)),
        ])
        .output();
}

/// A message of several lines as one, for a notification.
fn one_line(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if !out.is_empty() {
            out.push_str(if out.ends_with(':') { " " } else { " · " });
        }
        out.push_str(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_messages() {
        assert_eq!(one_line("a b:\n  x\n\n  y"), "a b: x · y");
        assert_eq!(one_line("single"), "single");
    }
}
