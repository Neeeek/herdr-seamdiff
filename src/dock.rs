//! The `dock` placement. A tab split in two, such as a lead agent on the left
//! and a grid of other agents on the right, keeps its first half on screen:
//! the review takes the place of the second half (the right or bottom side)
//! and gives it back when it closes.
//!
//! Opening splits a pane of that side for the review, then moves the side's
//! panes, still running, to a tab of their own ("Dock") in the same
//! arrangement, so that the review fills the side. Closing moves them back
//! around the review, which herdr then removes, so they fill the side again.
//! What was moved is recorded before anything moves. When herdr closes the
//! review's pane, the viewer has it run the plugin's `restore` action, which
//! puts the panes back from that record; if even that fails (the viewer was
//! killed outright), the next review or the `restore` action does it.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::herdr::{api, api_no_wait, state_dir, tab_after};

/// The tab that holds the side's panes while a review covers it.
const TAB_LABEL: &str = "Dock";

/// A pane, or a split of two, as `layout.export` describes them.
#[derive(Clone, Debug, PartialEq)]
enum Node {
    Pane {
        id: String,
        /// Tells the pane apart from a later one with the same id.
        terminal: String,
    },
    Split {
        down: bool,
        /// The first side's share.
        ratio: f64,
        first: Box<Node>,
        second: Box<Node>,
    },
}

impl Node {
    /// A node of `layout.export`, with its terminals left empty.
    fn from_layout(v: &Value) -> Option<Node> {
        match v.get("type")?.as_str()? {
            "pane" => Some(Node::Pane {
                id: v.get("pane_id")?.as_str()?.into(),
                terminal: String::new(),
            }),
            "split" => Some(Node::Split {
                down: v.get("direction")?.as_str()? == "down",
                ratio: v.get("ratio")?.as_f64()?,
                first: Box::new(Node::from_layout(v.get("first")?)?),
                second: Box::new(Node::from_layout(v.get("second")?)?),
            }),
            _ => None,
        }
    }

    fn to_json(&self) -> Value {
        match self {
            Node::Pane { id, terminal } => json!({ "pane": id, "terminal": terminal }),
            Node::Split {
                down,
                ratio,
                first,
                second,
            } => json!({
                "down": down,
                "ratio": ratio,
                "first": first.to_json(),
                "second": second.to_json(),
            }),
        }
    }

    fn from_json(v: &Value) -> Option<Node> {
        if let Some(id) = v.get("pane") {
            return Some(Node::Pane {
                id: id.as_str()?.into(),
                terminal: v.get("terminal")?.as_str()?.into(),
            });
        }
        Some(Node::Split {
            down: v.get("down")?.as_bool()?,
            ratio: v.get("ratio")?.as_f64()?,
            first: Box::new(Node::from_json(v.get("first")?)?),
            second: Box::new(Node::from_json(v.get("second")?)?),
        })
    }

    fn first_pane(&self) -> &str {
        match self {
            Node::Pane { id, .. } => id,
            Node::Split { first, .. } => first.first_pane(),
        }
    }

    /// Fills in each pane's terminal; None if a pane is gone.
    fn identify(self) -> Option<Node> {
        Some(match self {
            Node::Pane { id, .. } => {
                let (terminal, _) = pane_info(&id)?;
                Node::Pane { id, terminal }
            }
            Node::Split {
                down,
                ratio,
                first,
                second,
            } => Node::Split {
                down,
                ratio,
                first: Box::new(first.identify()?),
                second: Box::new(second.identify()?),
            },
        })
    }

    /// The node with only the panes `keep` accepts; a split left with one
    /// side becomes that side.
    fn prune(self, keep: &mut dyn FnMut(&str, &str) -> bool) -> Option<Node> {
        match self {
            Node::Pane { id, terminal } => {
                keep(&id, &terminal).then_some(Node::Pane { id, terminal })
            }
            Node::Split {
                down,
                ratio,
                first,
                second,
            } => match (first.prune(keep), second.prune(keep)) {
                (Some(f), Some(s)) => Some(Node::Split {
                    down,
                    ratio,
                    first: Box::new(f),
                    second: Box::new(s),
                }),
                (one, None) | (None, one) => one,
            },
        }
    }
}

/// A pane's terminal and tab, if the pane exists.
fn pane_info(pane: &str) -> Option<(String, String)> {
    let v = api("pane.get", json!({ "pane_id": pane })).ok()?;
    let p = v.pointer("/result/pane")?;
    Some((
        p.get("terminal_id")?.as_str()?.into(),
        p.get("tab_id")?.as_str()?.into(),
    ))
}

/// Whether `pane` still runs `terminal`.
fn alive(pane: &str, terminal: &str) -> bool {
    pane_info(pane).is_some_and(|(t, _)| t == terminal)
}

fn move_pane(pane: &str, destination: Value) -> Result<Value> {
    api(
        "pane.move",
        json!({ "pane_id": pane, "destination": destination, "focus": false }),
    )
}

/// A destination next to `target`, which keeps `ratio` of the space.
fn beside(tab: &str, target: &str, down: bool, ratio: f64) -> Value {
    json!({
        "type": "tab",
        "tab_id": tab,
        "split": if down { "down" } else { "right" },
        "target_pane_id": target,
        "ratio": ratio,
    })
}

/// herdr leaves the terminals of moved panes (and of the panes that grow
/// into their room) at their old size until something else changes the
/// layout; resizing a pane by nothing makes it bring every terminal to its
/// pane's size, so that what runs in them redraws to fit.
fn resync(pane: &str) {
    let _ = api(
        "pane.resize",
        json!({ "pane_id": pane, "direction": "right", "amount": 0 }),
    );
}

/// Moves the panes of `node` into `tab` in its arrangement, given that its
/// first pane already stands where the whole node goes.
fn unfold(node: &Node, tab: &str) -> Result<()> {
    if let Node::Split {
        down,
        ratio,
        first,
        second,
    } = node
    {
        move_pane(
            second.first_pane(),
            beside(tab, first.first_pane(), *down, *ratio),
        )?;
        unfold(first, tab)?;
        unfold(second, tab)?;
    }
    Ok(())
}

/// The side a review would cover in a tab.
pub struct Plan {
    tab: String,
    /// The root split's first share and direction.
    ratio: f64,
    down: bool,
    side: Node,
}

impl Plan {
    /// The pane to open the review next to.
    pub fn anchor(&self) -> &str {
        self.side.first_pane()
    }
}

/// The second half of `tab`'s root split, or None if the tab is not split.
pub fn plan(tab: &str) -> Option<Plan> {
    let v = api("layout.export", json!({ "tab_id": tab })).ok()?;
    match Node::from_layout(v.pointer("/result/layout/root")?)? {
        Node::Split {
            down,
            ratio,
            second,
            ..
        } => Some(Plan {
            tab: tab.into(),
            ratio,
            down,
            side: second.identify()?,
        }),
        Node::Pane { .. } => None,
    }
}

/// What a review covers, kept until it puts the panes back.
struct Record {
    review: String,
    review_terminal: String,
    workspace: Option<String>,
    origin_tab: String,
    /// The pane the review was called from, focused again at the end.
    origin_pane: Option<String>,
    ratio: f64,
    down: bool,
    side: Node,
}

impl Record {
    fn to_json(&self) -> Value {
        json!({
            "review": self.review,
            "review_terminal": self.review_terminal,
            "workspace": self.workspace,
            "origin_tab": self.origin_tab,
            "origin_pane": self.origin_pane,
            "ratio": self.ratio,
            "down": self.down,
            "side": self.side.to_json(),
        })
    }

    fn from_json(v: &Value) -> Option<Record> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
        Some(Record {
            review: s("review")?,
            review_terminal: s("review_terminal")?,
            workspace: s("workspace"),
            origin_tab: s("origin_tab")?,
            origin_pane: s("origin_pane"),
            ratio: v.get("ratio")?.as_f64()?,
            down: v.get("down")?.as_bool()?,
            side: Node::from_json(v.get("side")?)?,
        })
    }
}

fn record_file(dir: &Path, review: &str) -> PathBuf {
    dir.join(format!("dock-{}.json", review.replace(['/', ':'], "_")))
}

fn records(dir: &Path) -> Vec<Record> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("dock-"))
        .filter_map(|e| fs::read_to_string(e.path()).ok())
        .filter_map(|s| serde_json::from_str::<Value>(&s).ok())
        .filter_map(|v| Record::from_json(&v))
        .collect()
}

/// Moves the planned side out of the way of the review that was just
/// opened next to its first pane.
pub fn cover(
    plan: Plan,
    review: &str,
    review_terminal: &str,
    workspace: Option<&str>,
    origin_pane: Option<&str>,
) -> Result<()> {
    let dir = state_dir().context("herdr gave no plugin state directory")?;
    let record = Record {
        review: review.into(),
        review_terminal: review_terminal.into(),
        workspace: workspace.map(str::to_string),
        origin_tab: plan.tab.clone(),
        origin_pane: origin_pane.map(str::to_string),
        ratio: plan.ratio,
        down: plan.down,
        side: plan.side,
    };
    // Written first, so that whatever happens next can be undone.
    fs::write(record_file(&dir, review), record.to_json().to_string())
        .context("cannot record the docked panes")?;

    let moved = (|| -> Result<()> {
        let first = record.side.first_pane();
        let answer = move_pane(
            first,
            json!({ "type": "new_tab", "workspace_id": workspace, "label": TAB_LABEL }),
        )?;
        let dock_tab = answer
            .pointer("/result/move_result/pane/tab_id")
            .and_then(Value::as_str)
            .context("herdr did not say where the panes went")?;
        unfold(&record.side, dock_tab)?;
        let _ = tab_after(dock_tab, workspace, &record.origin_tab);
        // The review now fills the side; keep the split where it was.
        let _ = api(
            "layout.set_split_ratio",
            json!({ "tab_id": record.origin_tab, "path": [], "ratio": record.ratio }),
        );
        resync(review);
        let _ = api("pane.focus", json!({ "pane_id": review }));
        Ok(())
    })();
    if moved.is_err() {
        put_back(&dir, record, true);
    }
    moved
}

/// Moves a record's panes back where they were, as far as they still run.
fn put_back(dir: &Path, r: Record, quitting: bool) {
    let side = r.side.clone().prune(&mut |id, t| alive(id, t));
    if let Some(side) = side {
        let first = side.first_pane();
        // Around the review, which leaves the side to them when it closes.
        let placed = pane_info(&r.review)
            .filter(|(t, _)| *t == r.review_terminal)
            .and_then(|(_, tab)| {
                move_pane(first, beside(&tab, &r.review, r.down, 0.5))
                    .ok()
                    .map(|_| tab)
            })
            // The review is gone: beside the pane it was called from.
            .or_else(|| {
                let origin = r.origin_pane.as_deref()?;
                let (_, tab) = pane_info(origin)?;
                move_pane(first, beside(&tab, origin, r.down, r.ratio))
                    .ok()
                    .map(|_| tab)
            })
            // Or else in a tab of their own.
            .or_else(|| {
                let answer = move_pane(
                    first,
                    json!({ "type": "new_tab", "workspace_id": r.workspace, "label": TAB_LABEL }),
                )
                .ok()?;
                answer
                    .pointer("/result/move_result/pane/tab_id")?
                    .as_str()
                    .map(str::to_string)
            });
        if let Some(tab) = placed {
            let _ = unfold(&side, &tab);
            resync(side.first_pane());
        }
    }
    if quitting && let Some(origin) = &r.origin_pane {
        let _ = api("pane.focus", json!({ "pane_id": origin }));
    }
    let _ = fs::remove_file(record_file(dir, &r.review));
}

/// Puts back the panes covered by the review running in this pane.
pub fn restore() {
    let (Ok(pane), Some(dir)) = (env::var("HERDR_PANE_ID"), state_dir()) else {
        return;
    };
    if let Some(r) = records(&dir).into_iter().find(|r| r.review == pane) {
        put_back(&dir, r, true);
    }
}

/// Puts back the panes of reviews that ended without doing so.
pub fn heal() {
    let Some(dir) = state_dir() else {
        return;
    };
    for r in records(&dir) {
        if !alive(&r.review, &r.review_terminal) {
            put_back(&dir, r, false);
        }
    }
}

/// The command of the plugin's `restore` action.
pub const RESTORE: &str = "dock-restore";

/// Puts back the panes of every review that has ended, waiting a few
/// seconds for one that is still closing.
pub fn restore_ended() {
    let Some(dir) = state_dir() else {
        return;
    };
    for _ in 0..40 {
        heal();
        if records(&dir).is_empty() {
            return;
        }
        thread::sleep(Duration::from_millis(250));
    }
}

/// Puts the panes back however the viewer ends: when dropped (a normal end,
/// an error, a panic), or when it gets a signal, as when herdr closes the
/// pane. A closing pane takes down every process it started and herdr does
/// not answer meanwhile, so on a signal the viewer asks herdr to run the
/// `restore` action, which herdr starts on its own, and leaves at once.
pub struct Guard;

impl Guard {
    pub fn arm() -> Guard {
        if env::var_os("HERDR_PLUGIN_ENTRYPOINT_ID").is_some() {
            use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
            if let Ok(mut signals) = signal_hook::iterator::Signals::new([SIGHUP, SIGTERM, SIGINT])
            {
                thread::spawn(move || {
                    if let Some(sig) = signals.forever().next() {
                        let plugin =
                            env::var("HERDR_PLUGIN_ID").unwrap_or_else(|_| "seamdiff".into());
                        let _ = api_no_wait(
                            "plugin.action.invoke",
                            json!({ "plugin_id": plugin, "action_id": "restore" }),
                        );
                        std::process::exit(128 + sig);
                    }
                });
            }
        }
        Guard
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(id: &str) -> Node {
        Node::Pane {
            id: id.into(),
            terminal: format!("term-{id}"),
        }
    }

    fn split(down: bool, ratio: f64, first: Node, second: Node) -> Node {
        Node::Split {
            down,
            ratio,
            first: Box::new(first),
            second: Box::new(second),
        }
    }

    #[test]
    fn layout_export() {
        let v: Value = serde_json::from_str(
            r#"{"type":"split","direction":"right","ratio":0.5,
                "first":{"type":"pane","pane_id":"w1:p8","label":"a"},
                "second":{"type":"split","direction":"down","ratio":0.6,
                  "first":{"type":"pane","pane_id":"w1:p9"},
                  "second":{"type":"pane","pane_id":"w1:pA"}}}"#,
        )
        .unwrap();
        let n = Node::from_layout(&v).unwrap();
        let Node::Split {
            down,
            ratio,
            second,
            ..
        } = &n
        else {
            panic!("not a split")
        };
        assert!(!down);
        assert_eq!(*ratio, 0.5);
        assert_eq!(second.first_pane(), "w1:p9");
        assert_eq!(n.first_pane(), "w1:p8");
    }

    #[test]
    fn record_round_trip() {
        let side = split(
            true,
            0.6,
            pane("w1:p9"),
            split(false, 0.3, pane("w1:pA"), pane("w1:pC")),
        );
        let r = Record {
            review: "w1:pD".into(),
            review_terminal: "term-d".into(),
            workspace: Some("w1".into()),
            origin_tab: "w1:t4".into(),
            origin_pane: None,
            ratio: 0.45,
            down: false,
            side: side.clone(),
        };
        let back =
            Record::from_json(&serde_json::from_str(&r.to_json().to_string()).unwrap()).unwrap();
        assert_eq!(back.side, side);
        assert_eq!(back.origin_pane, None);
        assert_eq!(back.ratio, 0.45);
    }

    #[test]
    fn pruning() {
        let side = split(
            true,
            0.6,
            pane("a"),
            split(false, 0.3, pane("b"), pane("c")),
        );
        // One pane gone: its split gives way to the other side.
        let kept = side.clone().prune(&mut |id, _| id != "b").unwrap();
        assert_eq!(kept, split(true, 0.6, pane("a"), pane("c")));
        // The first pane gone: the rest moves up.
        let kept = side.clone().prune(&mut |id, _| id != "a").unwrap();
        assert_eq!(kept, split(false, 0.3, pane("b"), pane("c")));
        // A pane that now runs something else counts as gone.
        let kept = side
            .clone()
            .prune(&mut |id, t| id != "c" && t.starts_with("term-"));
        assert_eq!(kept, Some(split(true, 0.6, pane("a"), pane("b"))));
        assert_eq!(side.prune(&mut |_, _| false), None);
    }
}
