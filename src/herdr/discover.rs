//! Finding repositories and agents: those the workspace's panes work in,
//! and those around a folder, to choose from.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};

use super::api::call;
use super::config::{config, state_dir};
use super::reviews::load_reviews;
use super::{expand_tilde, same_dir, tilde};
use crate::git::Repo;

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
pub(super) fn agent_dir(name: &str, workspace: Option<&str>) -> Result<PathBuf> {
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
pub(super) fn no_repository(dir: &Path) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
