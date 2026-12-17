//! The herdr side: opening the viewer in a plugin pane, and handing focus
//! back when it closes.
//!
//! The repository is the one named with `-C <dir>` or `--agent <name>` (the
//! directory a herdr agent works in), else the focused pane's (from a plugin
//! action). `open-pane` also runs from scripts and key bindings, where herdr
//! gives no plugin environment; what it needs is then worked out here.
//!
//! By default the viewer gets a tab of its own, "Diff | <project>", right
//! after the tab it was called from (which stays as it was), and that tab is
//! selected. With the `dock` placement it covers the second half of a split
//! tab instead (see `dock`). A second call for the same repository switches
//! to the open review and reloads it instead of opening another one.

use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};

use crate::dock;
use crate::git::Repo;
use crate::unicode;

const DEFAULT_PLACEMENT: &str = "tab";

const OPEN_PANE_USAGE: &str = "\
seamdiff open-pane: open the viewer in a herdr pane

Usage:
  seamdiff open-pane [-C <dir>] [--agent <name>] [viewer arguments]

  -C <dir>          review the repository at <dir>
  --agent <name>    review the repository a herdr agent works in
                    (its name as `herdr agent list` shows it)
  viewer arguments  as for seamdiff itself: --staged, --branch, --fetch, -w,
                    revisions

Without -C or --agent: from a plugin action, the focused pane's repository;
run in a herdr pane (a terminal, a script), the current directory's;
elsewhere (a key binding), the focused pane's. In a folder outside any
repository, the pane opens on a list of the repositories around it to choose
from: those of the workspace's panes, and those listed in config.env
(repos=) or else found up to scan_depth folders below (2 by default).

The review opens in the workspace it was called from; calling it again for
the same repository and arguments switches to it and reloads it.
";

fn plugin_id() -> String {
    env::var("HERDR_PLUGIN_ID").unwrap_or_else(|_| "seamdiff".into())
}

/// The plugin directories herdr gives its actions and panes. `open-pane`
/// run from a script or a key binding gets none: they are worked out the
/// way herdr lays them out (set once, by `open_pane`).
struct Dirs {
    state: Option<PathBuf>,
    config: Option<PathBuf>,
}

static OUTSIDE_PLUGIN: OnceLock<Dirs> = OnceLock::new();

fn home() -> Option<PathBuf> {
    env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

fn xdg(var: &str, fallback: &str) -> Option<PathBuf> {
    env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| Some(home()?.join(fallback)))
}

fn outside_plugin_dirs() -> Dirs {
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
fn config(key: &str) -> Option<String> {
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

fn herdr_bin() -> String {
    env::var("HERDR_BIN_PATH").unwrap_or_else(|_| "herdr".into())
}

/// Runs a herdr CLI command and returns its JSON answer.
fn call(args: &[&str]) -> Result<Value> {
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

/// Where a new review tab goes in the tab row.
#[derive(Clone, Copy, Debug, PartialEq)]
enum TabPosition {
    First,
    /// Right after the tab the review was called from.
    Next,
    Last,
}

impl TabPosition {
    fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "first" | "start" => Some(Self::First),
            "next" | "after" | "after-current" | "" => Some(Self::Next),
            "last" | "end" => Some(Self::Last),
            _ => None,
        }
    }

    fn configured() -> Self {
        env::var("SEAMDIFF_TAB_POSITION")
            .ok()
            .or_else(|| config("tab_position"))
            .and_then(|s| Self::parse(&s))
            .unwrap_or(Self::Next)
    }

    /// The index to move `tab` to, given the workspace's tabs in order, or
    /// None when it already stands there.
    fn index(self, tabs: &[String], tab: &str, origin: Option<&str>) -> Option<usize> {
        let now = tabs.iter().position(|t| t == tab)?;
        let want = match self {
            Self::First => 0,
            Self::Last => tabs.len() - 1,
            Self::Next => {
                let o = tabs.iter().position(|t| Some(t.as_str()) == origin)?;
                if o < now { o + 1 } else { o }
            }
        };
        (want != now).then_some(want)
    }
}

/// Puts a freshly opened tab where `tab_position` says (herdr appends tabs).
fn place_tab(tab: &str, workspace: Option<&str>, origin: Option<&str>) -> Result<()> {
    move_tab(TabPosition::configured(), tab, workspace, origin)
}

/// Puts `tab` right after `origin`.
pub(crate) fn tab_after(tab: &str, workspace: Option<&str>, origin: &str) -> Result<()> {
    move_tab(TabPosition::Next, tab, workspace, Some(origin))
}

fn move_tab(
    pos: TabPosition,
    tab: &str,
    workspace: Option<&str>,
    origin: Option<&str>,
) -> Result<()> {
    let params = workspace.map_or_else(|| json!({}), |ws| json!({ "workspace_id": ws }));
    let list = api("tab.list", params)?;
    let tabs: Vec<String> = list
        .pointer("/result/tabs")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|t| t.get("tab_id")?.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if let Some(index) = pos.index(&tabs, tab, origin) {
        api("tab.move", json!({ "tab_id": tab, "insert_index": index }))?;
    }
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

// ---------------------------------------------------------------------------
// State: which pane reviews what, and where to go back to
// ---------------------------------------------------------------------------

pub(crate) fn state_dir() -> Option<PathBuf> {
    let dir = env::var_os("HERDR_PLUGIN_STATE_DIR")
        .map(PathBuf::from)
        .or_else(|| OUTSIDE_PLUGIN.get()?.state.clone())?;
    fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

fn reviews_file(dir: &Path) -> PathBuf {
    dir.join("reviews.json")
}

fn load_reviews(dir: &Path) -> Map<String, Value> {
    fs::read_to_string(reviews_file(dir))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn save_reviews(dir: &Path, reviews: &Map<String, Value>) {
    let _ = fs::write(
        reviews_file(dir),
        Value::Object(reviews.clone()).to_string(),
    );
}

/// The review pane recorded under `key` if it is still ours, with its tab.
///
/// herdr numbers panes afresh when it restarts, so after a restart (or a
/// review closed without `q`) the recorded id may name somebody else's pane,
/// such as an agent's. The terminal id, unique to the viewer's terminal,
/// tells them apart; keys are only ever sent to a pane that passes this.
fn live_review(reviews: &Map<String, Value>, key: &str) -> Option<(String, Option<String>)> {
    let entry = reviews.get(key)?;
    let pane = entry.get("pane")?.as_str()?;
    let terminal = entry.get("terminal")?.as_str()?;
    let info = call(&["pane", "get", pane]).ok()?;
    let now = info.pointer("/result/pane")?;
    if now.get("terminal_id")?.as_str()? != terminal {
        return None;
    }
    let tab = now
        .get("tab_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    Some((pane.to_string(), tab))
}

fn return_file(dir: &Path, pane: &str) -> PathBuf {
    dir.join(format!("return-{}", pane.replace(['/', ':'], "_")))
}

// ---------------------------------------------------------------------------
// Opening
// ---------------------------------------------------------------------------

/// The top directory of the git repository holding `dir`, or `dir` itself.
fn repo_root(dir: &str) -> PathBuf {
    Repo::discover(Path::new(dir))
        .map(|r| r.root)
        .unwrap_or_else(|_| PathBuf::from(dir))
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// What the review is called: the herdr project (workspace) name when the
/// review covers the workspace's own repository, otherwise the folder name
/// of the repository (a worktree, another checkout) or of the directory.
fn project_name(root: &Path, workspace_label: Option<&str>, workspace_cwd: Option<&str>) -> String {
    if let (Some(label), Some(ws_cwd)) = (workspace_label, workspace_cwd)
        && same_dir(root, &repo_root(ws_cwd))
    {
        return label.to_string();
    }
    root.file_name().map_or_else(
        || root.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// The viewer's arguments in a few words: `branch`, `staged -w`.
pub(crate) fn describe(args: &[String]) -> String {
    args.iter()
        .filter(|a| *a != "--fetch")
        .map(|a| match a.as_str() {
            "--staged" | "--cached" => "staged",
            "--branch" => "branch",
            other => other,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// What tells two reviews apart: the repository, the arguments (but for
/// --fetch, which is how one is loaded) and where it opened.
fn review_key(root: &str, what: &[String], placement: &str) -> String {
    format!("{root}\n{}\n{placement}", what.join(" "))
}

/// The key of the repository list opened on the folder `dir`.
fn pick_key(dir: &str, what: &[String], placement: &str) -> String {
    format!("pick\n{}", review_key(dir, what, placement))
}

/// What the tab of a repository list is called in place of a project.
const PICKER_NAME: &str = "choose a repository";

fn tab_label(project: &str, args: &[String]) -> String {
    let what = describe(args);
    // The name comes from a folder or a workspace: nothing but plain text
    // goes into herdr's tab bar.
    let label = if what.is_empty() {
        format!("Diff | {project}")
    } else {
        format!("Diff | {project} ({what})")
    };
    unicode::clean(&label)
}

/// Where `open-pane` was called from: the pane, its tab and workspace, and
/// the directory to review when none is named.
#[derive(Debug, Default)]
struct Origin {
    pane: Option<String>,
    tab: Option<String>,
    workspace: Option<String>,
    workspace_label: Option<String>,
    workspace_cwd: Option<String>,
    cwd: Option<PathBuf>,
}

impl Origin {
    fn find() -> Origin {
        let here = || env::current_dir().ok();
        if let Some(ctx) = env::var("HERDR_PLUGIN_CONTEXT_JSON")
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        {
            let pick = |k: &str| {
                ctx.get(k)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            };
            let pane = pick("focused_pane_id").or_else(|| env::var("HERDR_PANE_ID").ok());
            let tab = pick("tab_id")
                .or_else(|| env::var("HERDR_TAB_ID").ok())
                .or_else(|| pane_field(pane.as_deref()?, "tab_id"));
            return Origin {
                cwd: pick("focused_pane_cwd")
                    .or_else(|| pick("workspace_cwd"))
                    .map(PathBuf::from)
                    .or_else(here),
                pane,
                tab,
                workspace: pick("workspace_id"),
                workspace_label: pick("workspace_label"),
                workspace_cwd: pick("workspace_cwd"),
            };
        }
        // A script or a terminal in a herdr pane: that pane and the current
        // directory. Anywhere else (a key binding): the focused pane.
        let in_pane = env::var_os("HERDR_PANE_ID").is_some();
        let args: &[&str] = if in_pane {
            &["pane", "current", "--current"]
        } else {
            &["pane", "current"]
        };
        let pane = call(args)
            .ok()
            .and_then(|v| v.pointer("/result/pane").cloned());
        let get = |k: &str| {
            pane.as_ref()?
                .get(k)?
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let cwd = if in_pane {
            here()
        } else {
            get("foreground_cwd")
                .or_else(|| get("cwd"))
                .map(PathBuf::from)
                .or_else(here)
        };
        Origin {
            pane: get("pane_id"),
            tab: get("tab_id"),
            workspace: get("workspace_id"),
            cwd,
            ..Origin::default()
        }
    }
}

fn pane_field(pane: &str, field: &str) -> Option<String> {
    let info = call(&["pane", "get", pane]).ok()?;
    info.pointer(&format!("/result/pane/{field}"))?
        .as_str()
        .map(str::to_string)
}

/// `open-pane`'s own options; everything else goes to the viewer.
#[derive(Debug, Default, PartialEq)]
struct PaneOpts {
    dir: Option<String>,
    agent: Option<String>,
    viewer: Vec<String>,
}

fn parse_pane_args(args: &[String]) -> Result<PaneOpts> {
    let mut o = PaneOpts::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-C" => o.dir = Some(it.next().context("-C needs a directory")?.clone()),
            "--agent" => o.agent = Some(it.next().context("--agent needs a name")?.clone()),
            "--" => {
                o.viewer.push(a.clone());
                o.viewer.extend(it.by_ref().cloned());
            }
            _ => o.viewer.push(a.clone()),
        }
    }
    Ok(o)
}

/// A live agent as `herdr agent list` gives it.
struct Agent {
    name: Option<String>,
    pane: String,
    workspace: Option<String>,
    cwd: Option<String>,
}

fn agents() -> Result<Vec<Agent>> {
    let v = call(&["agent", "list"])?;
    let list = v
        .pointer("/result/agents")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let s = |a: &Value, k: &str| {
        a.get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    Ok(list
        .iter()
        .filter_map(|a| {
            Some(Agent {
                name: s(a, "name"),
                pane: s(a, "pane_id")?,
                workspace: s(a, "workspace_id"),
                cwd: s(a, "foreground_cwd").or_else(|| s(a, "cwd")),
            })
        })
        .collect())
}

/// The directory the agent called `name` works in: one in the workspace
/// the call came from first. herdr keeps names unique, but says so only in
/// its documentation.
fn agent_dir(name: &str, workspace: Option<&str>) -> Result<PathBuf> {
    let all = agents()?;
    let named: Vec<&Agent> = all
        .iter()
        .filter(|a| a.name.as_deref() == Some(name))
        .collect();
    let here: Vec<&Agent> = named
        .iter()
        .copied()
        .filter(|a| workspace.is_some() && a.workspace.as_deref() == workspace)
        .collect();
    let agent = match (here.as_slice(), named.as_slice()) {
        ([one], _) | ([], [one]) => *one,
        ([], []) => {
            let mut names: Vec<&str> = all.iter().filter_map(|a| a.name.as_deref()).collect();
            names.sort_unstable();
            names.dedup();
            if names.is_empty() {
                bail!(
                    "no agent named {name}: no agent has a name (herdr agent rename <pane> <name>)"
                );
            }
            bail!("no agent named {name}; agents: {}", names.join(", "));
        }
        (_, many) => {
            let panes: Vec<&str> = many.iter().map(|a| a.pane.as_str()).collect();
            bail!(
                "more than one agent is named {name} (panes {})",
                panes.join(", ")
            );
        }
    };
    agent
        .cwd
        .as_deref()
        .map(PathBuf::from)
        .with_context(|| format!("herdr does not say where agent {name} works"))
}

pub(crate) fn expand_tilde(p: &str) -> PathBuf {
    match (p.strip_prefix("~/"), home()) {
        (Some(rest), Some(h)) => h.join(rest),
        _ if p == "~" => home().unwrap_or_else(|| PathBuf::from(p)),
        _ => PathBuf::from(p),
    }
}

/// `p` with the home folder written as `~`, for messages.
pub(crate) fn tilde(p: &Path) -> String {
    match home().and_then(|h| p.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.display()),
        None => p.display().to_string(),
    }
}

/// `s` as a shell word.
fn shell_word(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-./:=@%+,~".contains(c));
    if plain {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

/// How to call seamdiff from a shell, for messages.
fn self_command() -> String {
    let on_path = env::var_os("PATH")
        .is_some_and(|p| env::split_paths(&p).any(|d| d.join("seamdiff").is_file()));
    if on_path {
        return "seamdiff".into();
    }
    // The plugin's launcher, not the build it starts (dist/ or target/).
    let exe = env::current_exe().ok();
    let launcher = env::var_os("HERDR_PLUGIN_ROOT")
        .map(PathBuf::from)
        .or_else(|| {
            exe.as_deref()?
                .ancestors()
                .find(|d| d.join("herdr-plugin.toml").is_file())
                .map(Path::to_path_buf)
        })
        .map(|root| root.join("bin/seamdiff"))
        .filter(|p| p.is_file());
    launcher
        .or(exe)
        .map(|p| shell_word(&tilde(&p)))
        .unwrap_or_else(|| "seamdiff".into())
}

/// A repository to offer: where it is, who works there (agents, panes) and
/// its branch.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Found {
    pub root: PathBuf,
    pub who: Vec<String>,
    pub agent: Option<String>,
    pub branch: Option<String>,
}

impl Found {
    fn at(root: PathBuf) -> Found {
        Found {
            root,
            who: Vec::new(),
            agent: None,
            branch: None,
        }
    }
}

fn repos_in(workspace: Option<&str>) -> Vec<Found> {
    let mut args = vec!["pane", "list"];
    if let Some(ws) = workspace {
        args.extend(["--workspace", ws]);
    }
    let Ok(v) = call(&args) else {
        return Vec::new();
    };
    let names: Vec<(String, String)> = agents()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|a| Some((a.pane, a.name?)))
        .collect();
    // Reviews open in the workspace are not somebody working there.
    let reviews: Vec<String> = state_dir()
        .map(|d| load_reviews(&d))
        .unwrap_or_default()
        .values()
        .filter_map(|v| Some(v.get("pane")?.as_str()?.to_string()))
        .collect();
    let panes = v
        .pointer("/result/panes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut found: Vec<Found> = Vec::new();
    for p in &panes {
        let s = |k: &str| p.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
        let (Some(id), Some(dir)) = (s("pane_id"), s("foreground_cwd").or_else(|| s("cwd"))) else {
            continue;
        };
        if reviews.iter().any(|r| r == id) {
            continue;
        }
        let Ok(repo) = Repo::discover(Path::new(dir)) else {
            continue;
        };
        let agent = names.iter().find(|(p, _)| p == id).map(|(_, n)| n.clone());
        let who = agent
            .clone()
            .or_else(|| s("label").map(str::to_string))
            .unwrap_or_else(|| format!("pane {id}"));
        match found.iter_mut().find(|f| same_dir(&f.root, &repo.root)) {
            Some(f) => {
                if !f.who.contains(&who) {
                    f.who.push(who);
                }
                if f.agent.is_none() {
                    f.agent = agent;
                }
            }
            None => found.push(Found {
                who: vec![who],
                agent,
                ..Found::at(repo.root)
            }),
        }
    }
    found
}

/// The error for a call that names no repository from a directory outside
/// of one, with none around to choose from either.
fn no_repository(dir: &Path) -> String {
    format!(
        "{} is not in a git repository, and none was found in the panes of \
         this workspace or below it. Name one with -C <dir> or --agent <name>, \
         or list yours in config.env (repos=).",
        tilde(dir)
    )
}

/// The command that opens the review of `f` from a script.
pub(crate) fn open_command(f: &Found, args: &[String]) -> String {
    let args: String = args.iter().map(|a| format!(" {}", shell_word(a))).collect();
    let target = match &f.agent {
        Some(name) => format!("--agent {name}"),
        None => format!("-C {}", shell_word(&tilde(&f.root))),
    };
    format!("{} open-pane{args} {target}", self_command())
}

// ---------------------------------------------------------------------------
// Choosing a repository
// ---------------------------------------------------------------------------

/// How deep below a folder the picker looks for repositories, unless
/// config.env says (`scan_depth`).
const SCAN_DEPTH: usize = 2;
/// The most folders the picker looks into.
const SCAN_LIMIT: usize = 5000;
/// Folders not worth a look: dependencies and build output.
const SKIP_DIRS: &[&str] = &["node_modules", "target", "vendor", "dist", "build"];

/// Repositories at most `depth` folders below `dir`, without looking inside
/// them or into hidden folders, and without following links.
fn repos_below(dir: &Path, depth: usize) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut level = vec![dir.to_path_buf()];
    let mut seen = 0;
    for _ in 0..depth {
        let mut next = Vec::new();
        for d in &level {
            let Ok(entries) = fs::read_dir(d) else {
                continue;
            };
            let mut subs: Vec<PathBuf> = entries
                .filter_map(|e| {
                    let e = e.ok()?;
                    let name = e.file_name();
                    let name = name.to_str()?;
                    if name.starts_with('.') || SKIP_DIRS.contains(&name) {
                        return None;
                    }
                    e.file_type().ok()?.is_dir().then(|| e.path())
                })
                .collect();
            subs.sort();
            for sub in subs {
                seen += 1;
                if seen > SCAN_LIMIT {
                    found.sort();
                    return found;
                }
                if sub.join(".git").exists() {
                    found.push(sub);
                } else {
                    next.push(sub);
                }
            }
        }
        level = next;
    }
    found.sort();
    found
}

/// The branch checked out in the repository at `root` (a short commit id
/// when detached), read from its HEAD without running git.
fn head_branch(root: &Path) -> Option<String> {
    let dot_git = root.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else {
        // A worktree or a submodule: `.git` is a file naming the real one.
        let link = fs::read_to_string(&dot_git).ok()?;
        root.join(link.trim().strip_prefix("gitdir:")?.trim())
    };
    let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    Some(match head.strip_prefix("ref: refs/heads/") {
        Some(branch) => branch.to_string(),
        None => head.chars().take(7).collect(),
    })
}

/// The paths of `repos=` in config.env below `dir`: separated by `:` as in
/// PATH, `~` for the home folder, relative ones taken from `dir`. Paths
/// elsewhere belong to other projects and are left out.
fn listed_repos(value: &str, dir: &Path) -> Vec<PathBuf> {
    // Below `dir` as written, or once links are resolved on both sides
    // (on macOS /var is a link to /private/var).
    let base = dir.canonicalize().ok();
    let inside = |p: &Path| {
        p.starts_with(dir)
            || base
                .as_ref()
                .is_some_and(|b| p.canonicalize().is_ok_and(|c| c.starts_with(b)))
    };
    value
        .split(':')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| dir.join(expand_tilde(p)))
        .filter(|p| inside(p))
        .collect()
}

/// Where the repositories of a picker, besides those of the panes, came from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Around {
    /// `repos=` in config.env.
    Listed,
    /// A search of the folders below, just now, so many deep.
    Found(usize),
    /// The last search of the folders below, remembered: so many seconds old.
    Remembered(u64),
}

impl Around {
    /// For the picker's toolbar.
    pub fn describe(self) -> String {
        match self {
            Around::Listed => "listed in config.env".into(),
            Around::Found(depth) => format!("found {depth} folders deep"),
            Around::Remembered(age) => {
                let when = match age {
                    0..60 => "just now".to_string(),
                    60..3600 => format!("{} min ago", age / 60),
                    3600..86400 => format!("{} h ago", age / 3600),
                    _ => format!("{} days ago", age / 86400),
                };
                format!("found {when}, r looks again")
            }
        }
    }
}

fn scans_file(dir: &Path) -> PathBuf {
    dir.join("scans.json")
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The repositories up to `depth` folders below `dir`: remembered from the
/// last search of `dir` unless `again`, and remembered for the next.
fn scan(dir: &Path, depth: usize, again: bool) -> (Vec<PathBuf>, Around) {
    let state = state_dir();
    let key = dir
        .canonicalize()
        .unwrap_or_else(|_| dir.to_path_buf())
        .display()
        .to_string();
    let mut scans: Map<String, Value> = state
        .as_deref()
        .and_then(|d| fs::read_to_string(scans_file(d)).ok())
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    if !again
        && let Some(entry) = scans.get(&key)
        && entry.get("depth").and_then(Value::as_u64) == Some(depth as u64)
        && let Some(list) = entry.get("repos").and_then(Value::as_array)
    {
        // A repository removed since is left out.
        let repos = list
            .iter()
            .filter_map(Value::as_str)
            .map(PathBuf::from)
            .filter(|r| r.join(".git").exists())
            .collect();
        let at = entry.get("at").and_then(Value::as_u64).unwrap_or(0);
        return (repos, Around::Remembered(unix_now().saturating_sub(at)));
    }
    let repos = repos_below(dir, depth);
    if let Some(d) = &state {
        scans.insert(
            key,
            json!({ "depth": depth, "repos": repos, "at": unix_now() }),
        );
        let _ = fs::write(scans_file(d), Value::Object(scans).to_string());
    }
    (repos, Around::Found(depth))
}

/// The repositories a picker on `dir` offers: those the workspace's panes
/// and agents work in, then those listed in config.env (`repos`) below
/// `dir`, or where none are, those up to `scan_depth` folders below it.
/// `again` searches the folders again instead of taking the last search.
pub(crate) fn find_repos(dir: &Path, workspace: Option<&str>, again: bool) -> (Vec<Found>, Around) {
    let mut all: Vec<Found> = Vec::new();
    let mut keys: Vec<PathBuf> = Vec::new();
    let mut add = |f: Found| {
        let key = f.root.canonicalize().unwrap_or_else(|_| f.root.clone());
        match keys.iter().position(|k| *k == key) {
            Some(i) => {
                let g = &mut all[i];
                for w in f.who {
                    if !g.who.contains(&w) {
                        g.who.push(w);
                    }
                }
                if g.agent.is_none() {
                    g.agent = f.agent;
                }
            }
            None => {
                keys.push(key);
                all.push(f);
            }
        }
    };
    for f in repos_in(workspace) {
        add(f);
    }
    let listed = config("repos").map_or_else(Vec::new, |v| listed_repos(&v, dir));
    let around = if listed.is_empty() {
        let depth = config("scan_depth")
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(SCAN_DEPTH);
        let (roots, around) = scan(dir, depth, again);
        for root in roots {
            add(Found::at(root));
        }
        around
    } else {
        for path in listed {
            if path.is_dir()
                && let Ok(repo) = Repo::discover(&path)
            {
                add(Found::at(repo.root));
            }
        }
        Around::Listed
    };
    for f in &mut all {
        f.branch = head_branch(&f.root);
    }
    (all, around)
}

/// A picker pane: what `open-pane` passed it, so that the review chosen in
/// it is the one `open-pane` would have opened.
#[derive(Debug, PartialEq)]
pub(crate) struct Pick {
    pub dir: PathBuf,
    pub workspace: Option<String>,
    workspace_label: Option<String>,
    workspace_cwd: Option<String>,
    placement: String,
    pub what: Vec<String>,
    pub fetch: bool,
    /// Drawn by another program: no herdr pane is this list, even if the
    /// environment names one (the pane that program runs in).
    embedded: bool,
}

impl Pick {
    pub fn from_env() -> Option<Pick> {
        let dir = env::var_os("SEAMDIFF_CWD")
            .map(PathBuf::from)
            .or_else(|| env::current_dir().ok())?;
        Pick::parse(&env::var("SEAMDIFF_PICK").ok()?, dir)
    }

    fn parse(json: &str, dir: PathBuf) -> Option<Pick> {
        let v: Value = serde_json::from_str(json).ok()?;
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
        Some(Pick {
            dir,
            workspace: s("workspace"),
            workspace_label: s("workspace_label"),
            workspace_cwd: s("workspace_cwd"),
            placement: s("placement").unwrap_or_else(|| DEFAULT_PLACEMENT.into()),
            what: v
                .get("what")
                .and_then(|w| serde_json::from_value(w.clone()).ok())
                .unwrap_or_default(),
            fetch: v.get("fetch").and_then(Value::as_bool).unwrap_or(false),
            embedded: false,
        })
    }

    /// The list for `seamdiff embed` on a folder outside any repository.
    pub fn embedded(dir: PathBuf, what: Vec<String>, fetch: bool) -> Result<Pick> {
        if find_repos(&dir, None, false).0.is_empty() {
            bail!("{}", no_repository(&dir));
        }
        Ok(Pick {
            dir,
            workspace: None,
            workspace_label: None,
            workspace_cwd: None,
            placement: DEFAULT_PLACEMENT.into(),
            what,
            fetch,
            embedded: true,
        })
    }

    /// The arguments of the review, as given to `open-pane`.
    pub fn args(&self) -> Vec<String> {
        let mut args = self.what.clone();
        if self.fetch {
            args.push("--fetch".into());
        }
        args
    }

    /// When the review of `root` is open already: goes there (reloading it)
    /// and forgets this picker, which is then to close.
    pub fn go_to_open_review(&self, root: &Path) -> bool {
        if self.embedded {
            return false;
        }
        let (Some(dir), Ok(pane)) = (state_dir(), env::var("HERDR_PANE_ID")) else {
            return false;
        };
        let key = review_key(&root.display().to_string(), &self.what, &self.placement);
        let mut reviews = load_reviews(&dir);
        let Some((other, tab)) = live_review(&reviews, &key) else {
            return false;
        };
        if other == pane || call(&["plugin", "pane", "focus", &other]).is_err() {
            return false;
        }
        if let Some(t) = &tab {
            let _ = call(&["tab", "focus", t]);
        }
        let _ = call(&[
            "pane",
            "send-keys",
            &other,
            if self.fetch { "F" } else { "r" },
        ]);
        reviews.retain(|_, v| v.get("pane").and_then(Value::as_str) != Some(pane.as_str()));
        save_reviews(&dir, &reviews);
        let _ = fs::remove_file(return_file(&dir, &pane));
        true
    }

    /// This pane is now the review of `root`: `open-pane` finds it there,
    /// and its tab says so.
    pub fn become_review(&self, root: &Path) {
        let project = project_name(
            root,
            self.workspace_label.as_deref(),
            self.workspace_cwd.as_deref(),
        );
        self.become_pane(
            review_key(&root.display().to_string(), &self.what, &self.placement),
            &project,
        );
    }

    /// This pane is the list again: `open-pane` no longer takes it for the
    /// review it was.
    pub fn become_list(&self) {
        let dir = self.dir.display().to_string();
        self.become_pane(pick_key(&dir, &self.what, &self.placement), PICKER_NAME);
    }

    /// Records this pane under `key`, and only there, and names its tab.
    fn become_pane(&self, key: String, project: &str) {
        if self.embedded {
            return;
        }
        let Ok(pane) = env::var("HERDR_PANE_ID") else {
            return;
        };
        let me = call(&["pane", "get", &pane]).ok();
        let get = |k: &str| {
            me.as_ref()?
                .pointer(&format!("/result/pane/{k}"))?
                .as_str()
                .map(str::to_string)
        };
        if let Some(dir) = state_dir() {
            let mut reviews = load_reviews(&dir);
            reviews.retain(|_, v| v.get("pane").and_then(Value::as_str) != Some(pane.as_str()));
            if let Some(terminal) = get("terminal_id") {
                reviews.insert(key, json!({ "pane": pane, "terminal": terminal }));
            }
            save_reviews(&dir, &reviews);
        }
        if self.placement == "tab"
            && let Some(tab) = get("tab_id")
        {
            let _ = call(&["tab", "rename", &tab, &tab_label(project, &self.what)]);
        }
    }
}

fn truthy(v: &str) -> bool {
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

pub fn open_pane(args: &[String]) -> Result<()> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print!("{OPEN_PANE_USAGE}");
        return Ok(());
    }
    if env::var_os("HERDR_PLUGIN_STATE_DIR").is_none()
        || env::var_os("HERDR_PLUGIN_CONFIG_DIR").is_none()
    {
        let _ = OUTSIDE_PLUGIN.set(outside_plugin_dirs());
    }
    let origin = Origin::find();

    let mut all_args: Vec<String> = config("args")
        .map(|a| a.split_whitespace().map(String::from).collect())
        .unwrap_or_default();
    all_args.extend(args.iter().cloned());
    let opts = parse_pane_args(&all_args)?;
    let mut viewer = opts.viewer.clone();
    let has = |v: &[String], a: &str| v.iter().any(|x| x == a);
    if has(&viewer, "--branch")
        && !has(&viewer, "--fetch")
        && config("fetch").is_some_and(|v| truthy(&v))
    {
        viewer.push("--fetch".into());
    }
    // Wrong arguments are reported here, not by a pane that opens to show them.
    if let Err(e) = crate::parse(viewer.clone()) {
        bail!("{}", e.to_string().lines().next().unwrap_or_default());
    }
    // What tells two reviews apart, and their tab label: --fetch is how one
    // is loaded, not a different one.
    let what: Vec<String> = viewer.iter().filter(|a| *a != "--fetch").cloned().collect();
    let fetch = has(&viewer, "--fetch");

    // The directory to review: named, or the caller's.
    let (dir, named) = match (&opts.agent, &opts.dir) {
        (Some(name), dir) => {
            let agent = agent_dir(name, origin.workspace.as_deref())?;
            let dir = dir
                .as_deref()
                .map_or(agent.clone(), |d| agent.join(expand_tilde(d)));
            (dir, Some(format!("--agent {name}")))
        }
        (None, Some(d)) => {
            let base = env::current_dir().unwrap_or_default();
            (base.join(expand_tilde(d)), Some("-C".to_string()))
        }
        (None, None) => (
            origin
                .cwd
                .clone()
                .context("cannot tell which directory to review")?,
            None,
        ),
    };
    if !dir.is_dir() {
        bail!("not a directory: {}", tilde(&dir));
    }
    let mut picking = false;
    let root_dir = match Repo::discover(&dir) {
        Ok(r) => r.root,
        // Two files need no repository.
        Err(_) if has(&viewer, "--files") => dir.clone(),
        Err(_) => match &named {
            Some(how) => bail!("{how}: {} is not in a git repository", tilde(&dir)),
            // Nothing to review here: the pane lets you choose one of the
            // repositories around, if there are any.
            None if find_repos(&dir, origin.workspace.as_deref(), false)
                .0
                .is_empty() =>
            {
                bail!("{}", no_repository(&dir))
            }
            None => {
                picking = true;
                dir.clone()
            }
        },
    };
    let root = root_dir.display().to_string();
    let cwd = dir.display().to_string();

    let mut placement = env::var("SEAMDIFF_PLACEMENT")
        .ok()
        .or_else(|| config("placement"))
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| DEFAULT_PLACEMENT.into());

    // Panes a review covered and could not put back (its pane was killed)
    // go back first.
    dock::heal();
    // `dock` covers the second half of a split tab; a tab that is not split
    // has nothing to cover, so the review gets a tab of its own.
    let dock = match (placement.as_str(), &origin.tab) {
        ("dock", Some(tab)) => dock::plan(tab),
        _ => None,
    };
    if placement == "dock" && dock.is_none() {
        placement = "tab".into();
    }

    let state = state_dir();
    let key = match picking {
        true => pick_key(&root, &what, &placement),
        false => review_key(&root, &what, &placement),
    };

    // Already reviewing this repository: go there and reload (fetching
    // first when asked to).
    if let Some(dir) = &state {
        let mut reviews = load_reviews(dir);
        if let Some((pane, review_tab)) = live_review(&reviews, &key)
            && call(&["plugin", "pane", "focus", &pane]).is_ok()
        {
            if let Some(t) = &origin.tab
                && Some(t) != review_tab.as_ref()
            {
                let _ = fs::write(return_file(dir, &pane), t);
            }
            if let Some(t) = &review_tab {
                let _ = call(&["tab", "focus", t]);
            }
            let key = if fetch && !picking { "F" } else { "r" };
            let _ = call(&["pane", "send-keys", &pane, key]);
            return Ok(());
        }
        // Gone or not ours any more: forget it and open a new one.
        if reviews.remove(&key).is_some() {
            save_reviews(dir, &reviews);
        }
    }

    let plugin = plugin_id();
    let mut cmd: Vec<String> = [
        "plugin",
        "pane",
        "open",
        "--plugin",
        &plugin,
        "--entrypoint",
        "diff",
    ]
    .map(String::from)
    .to_vec();
    let mut push = |a: &str, b: &str| {
        cmd.push(a.to_string());
        cmd.push(b.to_string());
    };
    push("--cwd", &cwd);
    push("--env", &format!("SEAMDIFF_CWD={cwd}"));
    if !viewer.is_empty() {
        // The whole arguments, and for a viewer older than this one, the
        // line it splits at blanks.
        push("--env", &format!("SEAMDIFF_ARGV={}", json!(viewer)));
        push("--env", &format!("SEAMDIFF_ARGS={}", viewer.join(" ")));
    }
    if picking {
        let pick = json!({
            "workspace": origin.workspace,
            "workspace_label": origin.workspace_label,
            "workspace_cwd": origin.workspace_cwd,
            "placement": placement,
            "what": what,
            "fetch": fetch,
        });
        push("--env", &format!("SEAMDIFF_PICK={pick}"));
    }
    // Each placement takes its own kind of target: overlay and popup always
    // cover the active pane and refuse targets, a tab may name its workspace,
    // split and zoomed need the pane they attach to. A dock review starts as
    // a split of the side it is about to cover.
    push(
        "--placement",
        if placement == "dock" {
            "split"
        } else {
            &placement
        },
    );
    match placement.as_str() {
        "dock" => {
            if let Some(plan) = &dock {
                push("--target-pane", plan.anchor());
                push("--direction", "right");
            }
        }
        "tab" => {
            if let Some(ws) = &origin.workspace {
                push("--workspace", ws);
            }
            if let Some(t) = &origin.tab {
                push("--env", &format!("SEAMDIFF_RETURN_TAB={t}"));
            }
        }
        "split" | "zoomed" => {
            if let Some(pane) = &origin.pane {
                push("--target-pane", pane);
            }
        }
        _ => {}
    }
    cmd.push("--focus".into());

    let refs: Vec<&str> = cmd.iter().map(String::as_str).collect();
    let res = call(&refs)?;
    let pane = res
        .pointer("/result/plugin_pane/pane/pane_id")
        .and_then(Value::as_str);
    let terminal = res
        .pointer("/result/plugin_pane/pane/terminal_id")
        .and_then(Value::as_str);
    let tab = res
        .pointer("/result/plugin_pane/pane/tab_id")
        .and_then(Value::as_str);

    if let (Some(plan), Some(pane), Some(terminal)) = (dock, pane, terminal) {
        dock::cover(
            plan,
            pane,
            terminal,
            origin.workspace.as_deref(),
            origin.pane.as_deref(),
        )?;
    }
    if placement == "tab"
        && let Some(tab) = tab
    {
        let project = project_name(
            &root_dir,
            origin.workspace_label.as_deref(),
            origin.workspace_cwd.as_deref(),
        );
        let project = if picking {
            PICKER_NAME.to_string()
        } else {
            project
        };
        let _ = call(&["tab", "rename", tab, &tab_label(&project, &what)]);
        let _ = place_tab(tab, origin.workspace.as_deref(), origin.tab.as_deref());
        // `--focus` focuses the pane but leaves another tab on screen.
        let _ = call(&["tab", "focus", tab]);
    }
    if let (Some(dir), Some(pane)) = (&state, pane) {
        // Left over from an earlier pane with the same id.
        let _ = fs::remove_file(return_file(dir, pane));
        if let Some(terminal) = terminal {
            let mut reviews = load_reviews(dir);
            reviews.insert(key, json!({ "pane": pane, "terminal": terminal }));
            save_reviews(dir, &reviews);
        }
    }
    Ok(())
}

/// Called when the viewer quits: back to the tab the review was opened from,
/// before herdr closes the viewer's own tab.
pub fn hand_back_focus() {
    if env::var_os("HERDR_PLUGIN_ENTRYPOINT_ID").is_none() {
        return;
    }
    let pane = env::var("HERDR_PANE_ID").ok();
    let state = state_dir();
    let from_state = match (&state, &pane) {
        (Some(dir), Some(pane)) => {
            let f = return_file(dir, pane);
            let t = fs::read_to_string(&f).ok().map(|s| s.trim().to_string());
            let _ = fs::remove_file(f);
            t
        }
        _ => None,
    };
    if let Some(tab) = from_state.or_else(|| env::var("SEAMDIFF_RETURN_TAB").ok()) {
        let _ = call(&["tab", "focus", &tab]);
    }
    // Forget this pane: it is about to close.
    if let (Some(dir), Some(pane)) = (&state, &pane) {
        let mut reviews = load_reviews(dir);
        reviews.retain(|_, v| v.get("pane").and_then(Value::as_str) != Some(pane.as_str()));
        save_reviews(dir, &reviews);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!(tab_label("myapp", &[]), "Diff | myapp");
        assert_eq!(
            tab_label("myapp", &["--staged".into()]),
            "Diff | myapp (staged)"
        );
    }

    #[test]
    fn pane_args() {
        let v = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        assert_eq!(
            parse_pane_args(&v("--branch --agent back -w")).unwrap(),
            PaneOpts {
                dir: None,
                agent: Some("back".into()),
                viewer: v("--branch -w"),
            }
        );
        assert_eq!(
            parse_pane_args(&v("-C sub --fetch --branch -- -C")).unwrap(),
            PaneOpts {
                dir: Some("sub".into()),
                agent: None,
                viewer: v("--fetch --branch -- -C"),
            }
        );
        assert!(parse_pane_args(&v("--agent")).is_err());
    }

    #[test]
    fn shell_words() {
        assert_eq!(shell_word("~/work/app"), "~/work/app");
        assert_eq!(shell_word("--branch"), "--branch");
        assert_eq!(shell_word("my app"), "'my app'");
        assert_eq!(shell_word("it's"), r"'it'\''s'");
        assert_eq!(shell_word(""), "''");
    }

    #[test]
    fn open_commands() {
        let back = Found {
            who: vec!["back".into()],
            agent: Some("back".into()),
            ..Found::at(PathBuf::from("/nonexistent/shop"))
        };
        let tools = Found::at(PathBuf::from("/nonexistent/my tools"));
        let args = ["--branch".to_string()];
        assert!(open_command(&back, &args).ends_with(" open-pane --branch --agent back"));
        assert!(
            open_command(&tools, &args).ends_with(" open-pane --branch -C '/nonexistent/my tools'")
        );
        assert!(
            no_repository(Path::new("/nonexistent"))
                .starts_with("/nonexistent is not in a git repository, and none was found")
        );
    }

    /// A folder of its own under the system's temporary folder.
    fn scratch(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("seamdiff-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn repositories_below() {
        let dir = scratch("below");
        for d in [
            "api/.git",
            "web/.git",
            "web/inner/.git",
            "group/lib/.git",
            "group/deeper/still/.git",
            ".hidden/x/.git",
            "node_modules/pkg/.git",
            "plain/sub",
        ] {
            fs::create_dir_all(dir.join(d)).unwrap();
        }
        let names = |depth| -> Vec<String> {
            repos_below(&dir, depth)
                .iter()
                .map(|p| p.strip_prefix(&dir).unwrap().display().to_string())
                .collect()
        };
        assert_eq!(names(1), ["api", "web"]);
        assert_eq!(names(2), ["api", "group/lib", "web"]);
        assert_eq!(names(3), ["api", "group/deeper/still", "group/lib", "web"]);
        assert!(names(0).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn branches_from_head() {
        let dir = scratch("head");
        fs::create_dir_all(dir.join("repo/.git")).unwrap();
        fs::write(dir.join("repo/.git/HEAD"), "ref: refs/heads/feat/x\n").unwrap();
        assert_eq!(head_branch(&dir.join("repo")).as_deref(), Some("feat/x"));
        // A worktree: .git is a file naming its git folder.
        fs::create_dir_all(dir.join("gitdirs/wt")).unwrap();
        fs::write(
            dir.join("gitdirs/wt/HEAD"),
            "3f2c1a9d0e5b6c7d8e9f00112233445566778899\n",
        )
        .unwrap();
        fs::create_dir_all(dir.join("wt")).unwrap();
        fs::write(dir.join("wt/.git"), "gitdir: ../gitdirs/wt\n").unwrap();
        assert_eq!(head_branch(&dir.join("wt")).as_deref(), Some("3f2c1a9"));
        assert_eq!(head_branch(&dir), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn listed_repos_of_this_folder_only() {
        let dir = scratch("listed");
        let other = scratch("listed-other");
        let listed = listed_repos(
            &format!(" api : {}/web :{}/x::", dir.display(), other.display()),
            &dir,
        );
        assert_eq!(listed, [dir.join("api"), dir.join("web")]);

        // The folder reached through a link, as /var is on macOS: a path
        // written through the link counts, and so does one written without
        // it that exists.
        fs::create_dir_all(dir.join("web")).unwrap();
        let alias = other.join("alias");
        std::os::unix::fs::symlink(&dir, &alias).unwrap();
        let listed = listed_repos(&format!("{}/web:api", dir.display()), &alias);
        assert_eq!(listed, [dir.join("web"), alias.join("api")]);
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&other);
    }

    #[test]
    fn picks() {
        let json = r#"{"workspace":"w2","workspace_label":"shop","workspace_cwd":"/w",
            "placement":"dock","what":["--branch","-w"],"fetch":true}"#;
        let pick = Pick::parse(json, PathBuf::from("/w")).unwrap();
        assert_eq!(pick.workspace.as_deref(), Some("w2"));
        assert_eq!(pick.placement, "dock");
        assert_eq!(pick.args(), ["--branch", "-w", "--fetch"]);
        let bare = Pick::parse("{}", PathBuf::from("/w")).unwrap();
        assert_eq!(bare.placement, DEFAULT_PLACEMENT);
        assert!(bare.what.is_empty() && !bare.fetch);
        assert!(Pick::parse("not json", PathBuf::from("/w")).is_none());
        assert_eq!(describe(&pick.args()), "branch -w");
    }

    #[test]
    fn where_the_list_came_from() {
        assert_eq!(Around::Listed.describe(), "listed in config.env");
        assert_eq!(Around::Found(2).describe(), "found 2 folders deep");
        assert_eq!(
            Around::Remembered(5).describe(),
            "found just now, r looks again"
        );
        assert_eq!(
            Around::Remembered(600).describe(),
            "found 10 min ago, r looks again"
        );
        assert_eq!(
            Around::Remembered(3 * 86400).describe(),
            "found 3 days ago, r looks again"
        );
    }

    #[test]
    fn one_line_messages() {
        assert_eq!(one_line("a b:\n  x\n\n  y"), "a b: x · y");
        assert_eq!(one_line("single"), "single");
    }

    #[test]
    fn tab_positions() {
        let tabs: Vec<String> = ["a", "b", "c", "new"].map(String::from).to_vec();
        let next = TabPosition::Next;
        assert_eq!(next.index(&tabs, "new", Some("a")), Some(1));
        assert_eq!(next.index(&tabs, "new", Some("b")), Some(2));
        assert_eq!(next.index(&tabs, "new", Some("c")), None);
        assert_eq!(next.index(&tabs, "new", None), None);
        assert_eq!(TabPosition::First.index(&tabs, "new", Some("b")), Some(0));
        assert_eq!(TabPosition::Last.index(&tabs, "new", Some("a")), None);
        assert_eq!(TabPosition::parse("FIRST"), Some(TabPosition::First));
        assert_eq!(TabPosition::parse("after"), Some(TabPosition::Next));
        assert_eq!(TabPosition::parse("last"), Some(TabPosition::Last));
        assert_eq!(TabPosition::parse("middle"), None);
    }

    #[test]
    fn project_names() {
        let root = Path::new("/nonexistent/work/myapp");
        // The workspace's own repository: its herdr name.
        assert_eq!(
            project_name(root, Some("MyApp"), Some("/nonexistent/work/myapp")),
            "MyApp"
        );
        // Anything else, or no workspace: the folder.
        assert_eq!(
            project_name(root, Some("MyApp"), Some("/nonexistent/other")),
            "myapp"
        );
        assert_eq!(project_name(root, None, None), "myapp");
    }
}
