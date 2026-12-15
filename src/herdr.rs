//! The herdr side: opening the viewer in a plugin pane for the directory of
//! the pane the user is looking at, and handing focus back when it closes.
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
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};

use crate::dock;
use crate::git::Repo;
use crate::unicode;

const DEFAULT_PLACEMENT: &str = "tab";

/// `KEY=VALUE` lines from the plugin's config.env (see `herdr plugin config-dir`).
fn config(key: &str) -> Option<String> {
    let dir = env::var_os("HERDR_PLUGIN_CONFIG_DIR")?;
    let text = fs::read_to_string(PathBuf::from(dir).join("config.env")).ok()?;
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
    let path = env::var_os("HERDR_SOCKET_PATH").context("HERDR_SOCKET_PATH is not set")?;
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

/// Sends a socket API request without waiting for the answer.
pub(crate) fn api_no_wait(method: &str, params: Value) -> Result<()> {
    let path = env::var_os("HERDR_SOCKET_PATH").context("HERDR_SOCKET_PATH is not set")?;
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
            &unicode::clean(body),
        ])
        .output();
}

// ---------------------------------------------------------------------------
// State: which pane reviews what, and where to go back to
// ---------------------------------------------------------------------------

pub(crate) fn state_dir() -> Option<PathBuf> {
    let dir = PathBuf::from(env::var_os("HERDR_PLUGIN_STATE_DIR")?);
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

fn tab_label(project: &str, args: &[String]) -> String {
    let what = args
        .iter()
        .map(|a| match a.as_str() {
            "--staged" | "--cached" => "staged",
            "--branch" => "branch",
            other => other,
        })
        .collect::<Vec<_>>()
        .join(" ");
    // The name comes from a folder or a workspace: nothing but plain text
    // goes into herdr's tab bar.
    let label = if what.is_empty() {
        format!("Diff | {project}")
    } else {
        format!("Diff | {project} ({what})")
    };
    unicode::clean(&label)
}

pub fn open_pane(args: &[String]) -> Result<()> {
    let ctx: Value = env::var("HERDR_PLUGIN_CONTEXT_JSON")
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    let pick = |k: &str| {
        ctx.get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let cwd = pick("focused_pane_cwd")
        .or_else(|| pick("workspace_cwd"))
        .or_else(|| env::current_dir().ok().map(|p| p.display().to_string()))
        .context("cannot tell which directory to review")?;
    let root_dir = repo_root(&cwd);
    let root = root_dir.display().to_string();

    let mut all_args: Vec<String> = config("args")
        .map(|a| a.split_whitespace().map(String::from).collect())
        .unwrap_or_default();
    all_args.extend(args.iter().cloned());

    let mut placement = env::var("SEAMDIFF_PLACEMENT")
        .ok()
        .or_else(|| config("placement"))
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| DEFAULT_PLACEMENT.into());

    let focused_pane = pick("focused_pane_id").or_else(|| env::var("HERDR_PANE_ID").ok());
    let origin_tab = pick("tab_id")
        .or_else(|| env::var("HERDR_TAB_ID").ok())
        .or_else(|| {
            let pane = focused_pane.as_deref()?;
            let info = call(&["pane", "get", pane]).ok()?;
            info.pointer("/result/pane/tab_id")?
                .as_str()
                .map(str::to_string)
        });

    // Panes a review covered and could not put back (its pane was killed)
    // go back first.
    dock::heal();
    // `dock` covers the second half of a split tab; a tab that is not split
    // has nothing to cover, so the review gets a tab of its own.
    let dock = match (placement.as_str(), &origin_tab) {
        ("dock", Some(tab)) => dock::plan(tab),
        _ => None,
    };
    if placement == "dock" && dock.is_none() {
        placement = "tab".into();
    }

    let state = state_dir();
    let key = format!("{root}\n{}\n{placement}", all_args.join(" "));

    // Already reviewing this repository: go there and reload.
    if let Some(dir) = &state {
        let mut reviews = load_reviews(dir);
        if let Some((pane, review_tab)) = live_review(&reviews, &key)
            && call(&["plugin", "pane", "focus", &pane]).is_ok()
        {
            if let Some(t) = &origin_tab
                && Some(t) != review_tab.as_ref()
            {
                let _ = fs::write(return_file(dir, &pane), t);
            }
            if let Some(t) = &review_tab {
                let _ = call(&["tab", "focus", t]);
            }
            let _ = call(&["pane", "send-keys", &pane, "r"]);
            return Ok(());
        }
        // Gone or not ours any more: forget it and open a new one.
        if reviews.remove(&key).is_some() {
            save_reviews(dir, &reviews);
        }
    }

    let plugin = env::var("HERDR_PLUGIN_ID").unwrap_or_else(|_| "seamdiff".into());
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
    if !all_args.is_empty() {
        push("--env", &format!("SEAMDIFF_ARGS={}", all_args.join(" ")));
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
            if let Some(ws) = pick("workspace_id") {
                push("--workspace", &ws);
            }
            if let Some(t) = &origin_tab {
                push("--env", &format!("SEAMDIFF_RETURN_TAB={t}"));
            }
        }
        "split" | "zoomed" => {
            if let Some(pane) = &focused_pane {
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
            pick("workspace_id").as_deref(),
            focused_pane.as_deref(),
        )?;
    }
    if placement == "tab"
        && let Some(tab) = tab
    {
        let project = project_name(
            &root_dir,
            pick("workspace_label").as_deref(),
            pick("workspace_cwd").as_deref(),
        );
        let _ = call(&["tab", "rename", tab, &tab_label(&project, &all_args)]);
        let _ = place_tab(tab, pick("workspace_id").as_deref(), origin_tab.as_deref());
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
