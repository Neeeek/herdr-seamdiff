//! State: which pane reviews what, and where to go back to.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::api::call;

fn reviews_file(dir: &Path) -> PathBuf {
    dir.join("reviews.json")
}

pub(super) fn load_reviews(dir: &Path) -> Map<String, Value> {
    fs::read_to_string(reviews_file(dir))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

pub(super) fn save_reviews(dir: &Path, reviews: &Map<String, Value>) {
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
pub(super) fn live_review(
    reviews: &Map<String, Value>,
    key: &str,
) -> Option<(String, Option<String>)> {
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

pub(super) fn return_file(dir: &Path, pane: &str) -> PathBuf {
    dir.join(format!("return-{}", pane.replace(['/', ':'], "_")))
}

/// What tells two reviews apart: the repository, the arguments (but for
/// --fetch, which is how one is loaded) and where it opened.
pub(super) fn review_key(root: &str, what: &[String], placement: &str) -> String {
    format!("{root}\n{}\n{placement}", what.join(" "))
}

/// The key of the repository list opened on the folder `dir`.
pub(super) fn pick_key(dir: &str, what: &[String], placement: &str) -> String {
    format!("pick\n{}", review_key(dir, what, placement))
}
