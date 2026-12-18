//! The plugin's folders and its config.env.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

use super::api::{herdr_bin, plugin_id};

/// The plugin directories herdr gives its actions and panes. `open-pane`
/// run from a script or a key binding gets none: they are worked out the
/// way herdr lays them out (set once, by `open_pane`).
pub(super) struct Dirs {
    state: Option<PathBuf>,
    config: Option<PathBuf>,
}

pub(super) static OUTSIDE_PLUGIN: OnceLock<Dirs> = OnceLock::new();

pub(super) fn home() -> Option<PathBuf> {
    env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

pub(super) fn xdg(var: &str, fallback: &str) -> Option<PathBuf> {
    env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| Some(home()?.join(fallback)))
}

pub(super) fn outside_plugin_dirs() -> Dirs {
    let id = plugin_id();
    let state = xdg("XDG_STATE_HOME", ".local/state").map(|s| s.join("herdr/plugins").join(&id));
    let config = Command::new(herdr_bin())
        .args(["plugin", "config-dir", &id])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()))
        .filter(|p| p.is_absolute());
    Dirs { state, config }
}

fn config_dir() -> Option<PathBuf> {
    env::var_os("HERDR_PLUGIN_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| OUTSIDE_PLUGIN.get()?.config.clone())
}

/// `KEY=VALUE` lines from the plugin's config.env (see `herdr plugin config-dir`).
pub(super) fn config(key: &str) -> Option<String> {
    let dir = config_dir()?;
    let text = fs::read_to_string(dir.join("config.env")).ok()?;
    text.lines().find_map(|l| {
        let l = l.trim();
        if l.starts_with('#') {
            return None;
        }
        let (k, v) = l.split_once('=')?;
        (k.trim() == key).then(|| v.trim().trim_matches('"').trim_matches('\'').to_string())
    })
}

pub(crate) fn state_dir() -> Option<PathBuf> {
    let dir = env::var_os("HERDR_PLUGIN_STATE_DIR")
        .map(PathBuf::from)
        .or_else(|| OUTSIDE_PLUGIN.get()?.state.clone())?;
    fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

pub(super) fn truthy(v: &str) -> bool {
    matches!(
        v.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// The arguments of `seamdiff embed`, after those config.env adds to every
/// review (`args`, `fetch`), as `open-pane` adds them.
pub fn embed_args(args: Vec<String>) -> Vec<String> {
    let _ = OUTSIDE_PLUGIN.set(outside_plugin_dirs());
    let mut all: Vec<String> = config("args")
        .map(|a| a.split_whitespace().map(String::from).collect())
        .unwrap_or_default();
    all.extend(args);
    let has = |a: &str| all.iter().any(|x| x == a);
    if has("--branch") && !has("--fetch") && config("fetch").is_some_and(|v| truthy(&v)) {
        // First, so that it stays an option whatever follows a `--`.
        all.insert(0, "--fetch".into());
    }
    all
}
