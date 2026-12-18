//! The pane that lists the repositories to choose from, and the review it
//! turns into.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use serde_json::{Value, json};

use super::api::call;
use super::config::state_dir;
use super::discover::{find_repos, no_repository};
use super::reviews::{live_review, load_reviews, pick_key, return_file, review_key, save_reviews};
use super::{DEFAULT_PLACEMENT, PICKER_NAME, project_name, tab_label};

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

#[cfg(test)]
mod tests {
    use super::super::describe;
    use super::*;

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
}
