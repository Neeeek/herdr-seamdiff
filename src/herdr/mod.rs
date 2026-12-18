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

mod api;
mod config;
mod discover;
mod pane;
mod pick;
mod reviews;

use std::path::{Path, PathBuf};

use crate::git::Repo;
use crate::unicode;

pub(crate) use api::{api, api_no_wait, notify};
use config::home;
pub(crate) use config::{embed_args, state_dir};
pub(crate) use discover::{Around, Found, find_repos, open_command};
pub(crate) use pane::{hand_back_focus, open_pane, tab_after};
pub(crate) use pick::Pick;

const DEFAULT_PLACEMENT: &str = "tab";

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
