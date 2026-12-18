//! `open-pane`: opening the viewer in a herdr pane, and handing focus back
//! when it closes.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use super::api::{api, call, plugin_id};
use super::config::{OUTSIDE_PLUGIN, config, outside_plugin_dirs, state_dir, truthy};
use super::discover::{agent_dir, find_repos, no_repository};
use super::reviews::{live_review, load_reviews, pick_key, return_file, review_key, save_reviews};
use super::{DEFAULT_PLACEMENT, PICKER_NAME, expand_tilde, project_name, tab_label, tilde};
use crate::dock;
use crate::git::Repo;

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

    let (opts, viewer) = viewer_args(args)?;
    // What tells two reviews apart, and their tab label: --fetch is how one
    // is loaded, not a different one.
    let what: Vec<String> = viewer.iter().filter(|a| *a != "--fetch").cloned().collect();
    let fetch = has(&viewer, "--fetch");

    let (dir, root_dir, picking) = target(&opts, &viewer, &origin)?;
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

    let reload = if fetch && !picking { "F" } else { "r" };
    if let Some(dir) = &state
        && go_to_review(dir, &key, &origin, reload)
    {
        return Ok(());
    }

    let pick = picking.then(|| {
        json!({
            "workspace": origin.workspace,
            "workspace_label": origin.workspace_label,
            "workspace_cwd": origin.workspace_cwd,
            "placement": placement,
            "what": what,
            "fetch": fetch,
        })
    });
    let cmd = pane_open_command(
        &origin,
        &cwd,
        &viewer,
        pick.as_ref(),
        &placement,
        dock.as_ref(),
    );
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
        settle_tab(tab, &root_dir, picking, &what, &origin);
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

/// Whether the arguments `v` have `a`.
fn has(v: &[String], a: &str) -> bool {
    v.iter().any(|x| x == a)
}

/// `open-pane`'s own options and the viewer's arguments: those config.env
/// adds to every review (`args`, `fetch`), then those given.
fn viewer_args(args: &[String]) -> Result<(PaneOpts, Vec<String>)> {
    let mut all_args: Vec<String> = config("args")
        .map(|a| a.split_whitespace().map(String::from).collect())
        .unwrap_or_default();
    all_args.extend(args.iter().cloned());
    let opts = parse_pane_args(&all_args)?;
    let mut viewer = opts.viewer.clone();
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
    Ok((opts, viewer))
}

/// What to review: the directory, the top of its repository (the directory
/// itself where there is none) and whether the pane is to open on a list
/// of the repositories around instead.
fn target(opts: &PaneOpts, viewer: &[String], origin: &Origin) -> Result<(PathBuf, PathBuf, bool)> {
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
        Err(_) if has(viewer, "--files") => dir.clone(),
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
    Ok((dir, root_dir, picking))
}

/// Already reviewing this repository: go there and reload it, with the key
/// `reload` (`F` fetches first). False when no review is recorded under
/// `key`, or the one recorded is gone: it is then forgotten.
fn go_to_review(dir: &Path, key: &str, origin: &Origin, reload: &str) -> bool {
    let mut reviews = load_reviews(dir);
    if let Some((pane, review_tab)) = live_review(&reviews, key)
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
        let _ = call(&["pane", "send-keys", &pane, reload]);
        return true;
    }
    // Gone or not ours any more: forget it and open a new one.
    if reviews.remove(key).is_some() {
        save_reviews(dir, &reviews);
    }
    false
}

/// The herdr command that opens the viewer's pane.
fn pane_open_command(
    origin: &Origin,
    cwd: &str,
    viewer: &[String],
    pick: Option<&Value>,
    placement: &str,
    dock: Option<&dock::Plan>,
) -> Vec<String> {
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
    push("--cwd", cwd);
    push("--env", &format!("SEAMDIFF_CWD={cwd}"));
    if !viewer.is_empty() {
        // The whole arguments, and for a viewer older than this one, the
        // line it splits at blanks.
        push("--env", &format!("SEAMDIFF_ARGV={}", json!(viewer)));
        push("--env", &format!("SEAMDIFF_ARGS={}", viewer.join(" ")));
    }
    if let Some(pick) = pick {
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
            placement
        },
    );
    match placement {
        "dock" => {
            if let Some(plan) = dock {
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
    cmd
}

/// Names the tab herdr opened for the review, puts it where `tab_position`
/// says and shows it.
fn settle_tab(tab: &str, root_dir: &Path, picking: bool, what: &[String], origin: &Origin) {
    let project = project_name(
        root_dir,
        origin.workspace_label.as_deref(),
        origin.workspace_cwd.as_deref(),
    );
    let project = if picking {
        PICKER_NAME.to_string()
    } else {
        project
    };
    let _ = call(&["tab", "rename", tab, &tab_label(&project, what)]);
    let _ = place_tab(tab, origin.workspace.as_deref(), origin.tab.as_deref());
    // `--focus` focuses the pane but leaves another tab on screen.
    let _ = call(&["tab", "focus", tab]);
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
}
