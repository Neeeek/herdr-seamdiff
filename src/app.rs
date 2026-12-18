//! Viewer state: the file list, the loaded comparison, scrolling and input.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};

use crate::git::{self, ChangedFile, Content, Repo, Source, Spec};
use crate::highlight::{self, Highlighted};
use crate::model::{Block, LineMap, Side, compute_blocks};
use crate::tree::Tree;

pub const NO_BLOCK: u32 = u32::MAX;

pub enum Msg {
    Input(Event),
    /// Work done in the background, for the review with this id: one left for
    /// the repository list may still have had some under way.
    Highlight(u64, highlight::Done),
    /// A `--fetch` finished: the ref it updated, or why it could not.
    Fetched(u64, Result<String, String>),
}

/// Fetching the base of a `--branch` review from origin.
#[derive(Clone, Debug, PartialEq)]
pub enum Fetch {
    Idle,
    Running,
    /// The last fetch failed: the review uses the local base.
    Failed(String),
}

/// The loaded comparison of one file.
pub struct FileView {
    pub left: Arc<Vec<String>>,
    pub right: Arc<Vec<String>>,
    /// Shown instead of the text: "Binary file", "File is too large", …
    pub left_note: Option<String>,
    pub right_note: Option<String>,
    pub blocks: Vec<Block>,
    /// Block index per line, or NO_BLOCK.
    pub line_block_l: Vec<u32>,
    pub line_block_r: Vec<u32>,
    pub map: LineMap,
    pub hl_l: Option<Highlighted>,
    pub hl_r: Option<Highlighted>,
    /// Highlighting jobs sent for this file and not answered yet.
    pub hl_pending: u8,
    ignore_ws: bool,
}

impl FileView {
    pub fn lines(&self, side: Side) -> &[String] {
        match side {
            Side::Left => &self.left,
            Side::Right => &self.right,
        }
    }

    pub fn line_block(&self, side: Side) -> &[u32] {
        match side {
            Side::Left => &self.line_block_l,
            Side::Right => &self.line_block_r,
        }
    }

    pub fn highlight(&self, side: Side) -> Option<&Highlighted> {
        match side {
            Side::Left => self.hl_l.as_ref(),
            Side::Right => self.hl_r.as_ref(),
        }
    }

    fn rebuild(&mut self, ignore_ws: bool) {
        let comparable = self.left_note.is_none() && self.right_note.is_none();
        self.blocks = if comparable {
            compute_blocks(&self.left, &self.right, ignore_ws)
        } else {
            Vec::new()
        };
        self.line_block_l = vec![NO_BLOCK; self.left.len()];
        self.line_block_r = vec![NO_BLOCK; self.right.len()];
        for (i, b) in self.blocks.iter().enumerate() {
            self.line_block_l[b.l1..b.l2].fill(i as u32);
            self.line_block_r[b.r1..b.r2].fill(i as u32);
        }
        self.map = LineMap::new(&self.blocks, self.left.len(), self.right.len());
        self.ignore_ws = ignore_ws;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Tree,
    Diff,
}

/// Screen areas from the last layout, for mouse hits and scroll limits.
#[derive(Clone, Copy, Debug, Default)]
pub struct Geometry {
    pub area: Rect,
    pub toolbar: Rect,
    pub tree: Rect,
    pub left_code: Rect,
    pub left_nums: Rect,
    pub conn: Rect,
    pub right_nums: Rect,
    pub right_code: Rect,
    pub scrollbar: Rect,
    pub body_h: u16,
    pub btn_prev_diff: Rect,
    pub btn_next_diff: Rect,
    pub btn_prev_file: Rect,
    pub btn_next_file: Rect,
}

impl Geometry {
    /// `single`: the one side a new or deleted file has, shown across the
    /// whole width; the other side and the connector get no room.
    pub fn compute(area: Rect, show_tree: bool, nums_w: u16, single: Option<Side>) -> Geometry {
        let mut g = Geometry {
            area,
            ..Default::default()
        };
        let (x, y, w, h) = (area.x, area.y, area.width, area.height);
        g.toolbar = Rect::new(x, y, w, 1.min(h));
        let body_y = y + 2.min(h);
        let body_h = h.saturating_sub(3);
        g.body_h = body_h;
        let tree_w = if show_tree && w >= 70 {
            (w * 22 / 100).clamp(24, 48)
        } else {
            0
        };
        if tree_w > 0 {
            g.tree = Rect::new(x, body_y, tree_w, body_h);
        }
        let dx = x + tree_w + u16::from(tree_w > 0);
        let dw = w.saturating_sub(dx - x);
        g.scrollbar = Rect::new((dx + dw).saturating_sub(1), body_y, 1.min(dw), body_h);
        let cw = dw.saturating_sub(1);
        if let Some(side) = single {
            let nums_w = nums_w.min(cw);
            let nums = Rect::new(dx, body_y, nums_w, body_h);
            let code = Rect::new(dx + nums_w, body_y, cw - nums_w, body_h);
            let none = Rect::new(dx, body_y, 0, body_h);
            g.conn = none;
            (g.left_nums, g.left_code, g.right_nums, g.right_code) = match side {
                Side::Left => (nums, code, none, none),
                Side::Right => (none, none, nums, code),
            };
            return g;
        }
        let conn_w = if cw >= 120 {
            6
        } else if cw >= 70 {
            4
        } else {
            2
        };
        let side_w = cw.saturating_sub(conn_w) / 2;
        let right_w = cw.saturating_sub(conn_w).saturating_sub(side_w);
        let nums_w = nums_w.min(side_w);
        g.left_code = Rect::new(dx, body_y, side_w - nums_w, body_h);
        g.left_nums = Rect::new(dx + side_w - nums_w, body_y, nums_w, body_h);
        g.conn = Rect::new(dx + side_w, body_y, conn_w.min(cw), body_h);
        g.right_nums = Rect::new(g.conn.right(), body_y, nums_w.min(right_w), body_h);
        g.right_code = Rect::new(
            g.right_nums.right(),
            body_y,
            right_w.saturating_sub(nums_w),
            body_h,
        );
        g
    }

    pub fn anchor(&self) -> isize {
        (self.body_h / 3) as isize
    }

    pub fn side_at(&self, p: Position) -> Option<Side> {
        if self.left_code.contains(p) || self.left_nums.contains(p) {
            Some(Side::Left)
        } else if self.right_code.contains(p)
            || self.right_nums.contains(p)
            || self.conn.contains(p)
            || self.scrollbar.contains(p)
        {
            Some(Side::Right)
        } else {
            None
        }
    }
}

pub struct App {
    repo: Option<Repo>,
    pub spec: Spec,
    pub files: Vec<ChangedFile>,
    pub tree: Tree,
    pub current: Option<usize>,
    views: HashMap<usize, FileView>,
    pub focus: Focus,
    /// The side whose scroll position is authoritative; the other follows.
    pub master: Side,
    pub top: isize,
    pub hscroll: usize,
    /// The editor driven by the keyboard.
    pub kb_side: Side,
    pub show_tree: bool,
    pub ignore_ws: bool,
    pub tree_sel: usize,
    pub tree_scroll: usize,
    /// The difference reached with next / previous, while the view stays put.
    nav: Option<(usize, Side, isize)>,
    pub help: bool,
    /// A short message shown in the status bar until `flash_until`.
    pub flash: Option<String>,
    pub flash_until: Option<Instant>,
    pub quit: bool,
    /// Opened from the repository list, which `b` goes back to.
    pub from_list: bool,
    /// Left for the repository list.
    pub back: bool,
    /// Tells this review from others opened before it in the same pane.
    pub id: u64,
    pub geom: Geometry,
    generation: u64,
    hl_jobs: Sender<highlight::Job>,
    dragging_scrollbar: bool,
    /// A `--branch` review: its base can be fetched (`F`).
    pub branch: bool,
    pub fetch: Fetch,
    msgs: Sender<Msg>,
}

pub fn digits(n: usize) -> u16 {
    let mut d = 1;
    let mut n = n / 10;
    while n > 0 {
        d += 1;
        n /= 10;
    }
    d
}

fn human_size(n: u64) -> String {
    let n = n as f64;
    if n >= 1024.0 * 1024.0 {
        format!("{:.1} MB", n / 1024.0 / 1024.0)
    } else if n >= 1024.0 {
        format!("{:.1} KB", n / 1024.0)
    } else {
        format!("{n} B")
    }
}

impl App {
    pub fn new(
        id: u64,
        repo: Option<Repo>,
        spec: Spec,
        files: Vec<ChangedFile>,
        ignore_ws: bool,
        hl_jobs: Sender<highlight::Job>,
        msgs: Sender<Msg>,
    ) -> App {
        let tree = Tree::build(&files);
        let mut app = App {
            repo,
            spec,
            files,
            tree,
            current: None,
            views: HashMap::new(),
            focus: Focus::Diff,
            master: Side::Right,
            top: 0,
            hscroll: 0,
            kb_side: Side::Right,
            show_tree: true,
            ignore_ws,
            tree_sel: 0,
            tree_scroll: 0,
            nav: None,
            help: false,
            flash: None,
            flash_until: None,
            quit: false,
            from_list: false,
            back: false,
            id,
            geom: Geometry::default(),
            generation: 0,
            hl_jobs,
            dragging_scrollbar: false,
            branch: false,
            fetch: Fetch::Idle,
            msgs,
        };
        if app.files.len() <= 1 {
            app.show_tree = false;
        }
        app
    }

    /// Opens the first file; call once the screen size is known, so that
    /// the first difference lands where it should.
    pub fn start(&mut self, area: Rect) {
        self.set_area(area);
        if let Some(&first) = self.tree.order.first() {
            self.open(first);
        }
    }

    pub fn set_area(&mut self, area: Rect) {
        let nums = self.nums_width();
        self.geom = Geometry::compute(area, self.show_tree, nums, self.single());
    }

    /// The only side of a new file (right) or a deleted one (left): there is
    /// nothing to compare it with, so it is shown alone, across the width.
    pub fn single(&self) -> Option<Side> {
        let f = self.file()?;
        if !f.status.has_left() {
            Some(Side::Right)
        } else if !f.status.has_right() {
            Some(Side::Left)
        } else {
            None
        }
    }

    pub fn relayout(&mut self) {
        self.set_area(self.geom.area);
    }

    pub fn nums_width(&self) -> u16 {
        let n = self.view().map_or(1, |v| v.left.len().max(v.right.len()));
        digits(n).max(3) + 2
    }

    pub fn view(&self) -> Option<&FileView> {
        self.views.get(&self.current?)
    }

    pub fn file(&self) -> Option<&ChangedFile> {
        self.files.get(self.current?)
    }

    pub fn tree_width_visible(&self) -> bool {
        self.geom.tree.width > 0
    }

    // ------------------------------------------------------------------
    // Loading
    // ------------------------------------------------------------------

    fn read(&self, src: &Source, path: &str) -> Content {
        match (&self.repo, src) {
            (_, Source::File(p)) => git::read_file(p),
            (Some(repo), _) => repo.read(src, path),
            (None, _) => Content::Missing,
        }
    }

    fn load(&self, idx: usize) -> FileView {
        let f = &self.files[idx];
        let lc = if f.status.has_left() {
            self.read(&self.spec.left, &f.old_path)
        } else {
            Content::Missing
        };
        let rc = if f.status.has_right() {
            self.read(&self.spec.right, &f.path)
        } else {
            Content::Missing
        };
        let unpack = |c: Content| -> (Vec<String>, Option<String>) {
            match c {
                Content::Text(t) => (git::split_lines(&t), None),
                Content::Missing => (Vec::new(), None),
                Content::Binary(n) => (Vec::new(), Some(format!("Binary file, {}", human_size(n)))),
                Content::TooLarge(n) => (
                    Vec::new(),
                    Some(format!("File is too large ({})", human_size(n))),
                ),
                Content::Error(e) => (Vec::new(), Some(e)),
            }
        };
        let (left, left_note) = unpack(lc);
        let (right, right_note) = unpack(rc);
        let mut v = FileView {
            left: Arc::new(left),
            right: Arc::new(right),
            left_note,
            right_note,
            blocks: Vec::new(),
            line_block_l: Vec::new(),
            line_block_r: Vec::new(),
            map: LineMap::default(),
            hl_l: None,
            hl_r: None,
            hl_pending: 0,
            ignore_ws: self.ignore_ws,
        };
        v.rebuild(self.ignore_ws);
        for (side, lines, path) in [
            (Side::Left, &v.left, &f.old_path),
            (Side::Right, &v.right, &f.path),
        ] {
            if !lines.is_empty() {
                let job = highlight::Job {
                    file: idx,
                    side,
                    generation: self.generation,
                    path: path.clone(),
                    lines: Arc::clone(lines),
                };
                if self.hl_jobs.send(job).is_ok() {
                    v.hl_pending += 1;
                }
            }
        }
        v
    }

    pub fn apply_highlight(&mut self, done: highlight::Done) {
        if done.generation != self.generation {
            return;
        }
        if let Some(v) = self.views.get_mut(&done.file) {
            v.hl_pending = v.hl_pending.saturating_sub(1);
            match done.side {
                Side::Left => v.hl_l = done.result,
                Side::Right => v.hl_r = done.result,
            }
        }
    }

    pub fn open(&mut self, idx: usize) {
        if idx >= self.files.len() {
            return;
        }
        if !self.views.contains_key(&idx) {
            let v = self.load(idx);
            self.views.insert(idx, v);
        }
        let ws = self.ignore_ws;
        if let Some(v) = self.views.get_mut(&idx)
            && v.ignore_ws != ws
        {
            v.rebuild(ws);
        }
        self.current = Some(idx);
        if let Some(row) = self.tree.reveal(idx) {
            self.tree_sel = row;
            self.keep_tree_selection_visible();
        }
        self.relayout();
        self.hscroll = 0;
        self.master = self.single().unwrap_or(Side::Right);
        self.top = 0;
        self.nav = None;
        if self.view().is_some_and(|v| !v.blocks.is_empty()) {
            self.goto_block(0);
        }
    }

    pub fn reload(&mut self) -> Result<()> {
        let Some(repo) = &self.repo else {
            return Ok(());
        };
        let files = repo.changes(&self.spec)?;
        let keep = self.file().map(|f| f.path.clone());
        let (master, top) = (self.master, self.top);
        self.generation += 1;
        self.views.clear();
        self.files = files;
        self.tree = Tree::build(&self.files);
        self.current = None;
        let kept = keep.and_then(|p| self.files.iter().position(|f| f.path == p));
        if let Some(idx) = kept.or_else(|| self.tree.order.first().copied()) {
            self.open(idx);
            if kept.is_some() {
                // Same file as before: stay where the reader was.
                self.master = master;
                self.top = top.clamp(0, self.max_top(master));
                self.nav = None;
            }
        }
        self.say(format!("Reloaded: {} changed files", self.files.len()));
        Ok(())
    }

    /// Shows `msg` in the status bar for a few seconds.
    pub fn say(&mut self, msg: impl Into<String>) {
        self.say_for(msg, Duration::from_millis(2500));
    }

    fn say_for(&mut self, msg: impl Into<String>, how_long: Duration) {
        self.flash = Some(msg.into());
        self.flash_until = Some(Instant::now() + how_long);
    }

    /// Fetches the base of a `--branch` review from origin in the
    /// background; `apply_fetch` takes the answer.
    pub fn start_fetch(&mut self) {
        if !self.branch {
            return self.say("F fetches the base of a --branch review");
        }
        if self.fetch == Fetch::Running {
            return self.say("Already fetching");
        }
        let Some(repo) = self.repo.clone() else {
            return;
        };
        self.fetch = Fetch::Running;
        let tx = self.msgs.clone();
        let id = self.id;
        thread::spawn(move || {
            let _ = tx.send(Msg::Fetched(id, repo.fetch_base()));
        });
    }

    /// After a fetch: the base may have moved, so the comparison is worked
    /// out again, and reloaded if it changed.
    pub fn apply_fetch(&mut self, result: Result<String, String>) {
        let fetched = match result {
            Ok(r) => {
                self.fetch = Fetch::Idle;
                Some(r)
            }
            Err(e) => {
                self.fetch = Fetch::Failed(e);
                None
            }
        };
        let Some(repo) = &self.repo else {
            return;
        };
        let moved = match repo.branch_spec() {
            Ok(spec) => {
                let moved = spec.list_args != self.spec.list_args;
                self.spec = spec;
                moved
            }
            Err(e) => return self.say(e.to_string()),
        };
        if moved && let Err(e) = self.reload() {
            return self.say(e.to_string());
        }
        match (&self.fetch, fetched) {
            (Fetch::Failed(e), _) => {
                let msg = format!("Fetch failed, the base is local: {e}");
                self.say_for(msg, Duration::from_secs(8));
            }
            (_, Some(r)) if moved => self.say(format!("Fetched {r}: new base")),
            (_, Some(r)) => self.say(format!("Fetched {r}: the base is the same")),
            _ => {}
        }
    }

    /// Drops the status message once its time is up; true if it did.
    pub fn expire_flash(&mut self) -> bool {
        match self.flash_until {
            Some(t) if Instant::now() >= t => {
                self.flash = None;
                self.flash_until = None;
                true
            }
            _ => false,
        }
    }

    pub fn set_ignore_ws(&mut self, on: bool) {
        self.ignore_ws = on;
        if let Some(idx) = self.current {
            let (master, top) = (self.master, self.top);
            if let Some(v) = self.views.get_mut(&idx) {
                v.rebuild(on);
            }
            self.master = master;
            self.top = top.clamp(0, self.max_top(master));
            self.nav = None;
        }
        self.say(if on {
            "Whitespace ignored: spacing-only changes are hidden"
        } else {
            "Whitespace compared: spacing changes are shown"
        });
    }

    // ------------------------------------------------------------------
    // Scrolling
    // ------------------------------------------------------------------

    fn n_lines(&self, side: Side) -> usize {
        self.view().map_or(0, |v| v.lines(side).len())
    }

    /// The last line can scroll up to two thirds of the screen.
    pub fn max_top(&self, side: Side) -> isize {
        let h = self.geom.body_h as isize;
        (self.n_lines(side) as isize + h / 3 - h).max(0)
    }

    /// First visible line of a side. The follower is placed so that the
    /// line one third down the screen corresponds to the master's.
    pub fn top_of(&self, side: Side) -> isize {
        if side == self.master {
            return self.top;
        }
        let Some(v) = self.view() else { return 0 };
        let a = self.geom.anchor() as f64;
        let p = self.top as f64 + a + 0.5;
        let q = v.map.convert(self.master, p);
        let t = (q - a - 0.5).round() as isize;
        t.clamp(0, self.max_top(side))
    }

    fn set_master(&mut self, side: Side) {
        if self.master != side {
            let t = self.top_of(side);
            self.master = side;
            self.top = t;
        }
    }

    pub fn scroll(&mut self, side: Side, delta: isize) {
        let single = self.single();
        let side = single.unwrap_or(side);
        if single.is_some() {
            self.set_master(side);
            self.top = (self.top + delta).clamp(0, self.max_top(side));
            return;
        }
        for _ in 0..delta.unsigned_abs() {
            self.step(side, delta.signum());
        }
    }

    /// One line up or down. The side scrolled leads, unless the other would
    /// jump with it, where it has more lines than this one (lines deleted or
    /// added on that side alone), or this one is at its end: then the other
    /// leads, a line at a time, so that no line is skipped. Both start from
    /// where they are on screen, so that changing the lead moves neither.
    fn step(&mut self, side: Side, dir: isize) {
        let other = side.other();
        let (here, there) = (self.top_of(side), self.top_of(other));
        let (master, top) = (self.master, self.top);
        self.master = side;
        self.top = (here + dir).clamp(0, self.max_top(side));
        if self.top != here && (self.top_of(other) - there).abs() <= 1 {
            return;
        }
        self.master = other;
        self.top = (there + dir).clamp(0, self.max_top(other));
        if self.top == there {
            // Both at their end.
            (self.master, self.top) = (master, top);
        }
    }

    pub fn scroll_to_end(&mut self, end: bool) {
        let side = if self.n_lines(Side::Left) > self.n_lines(Side::Right) {
            Side::Left
        } else {
            Side::Right
        };
        self.master = side;
        self.top = if end { self.max_top(side) } else { 0 };
    }

    pub fn hscroll_by(&mut self, delta: isize) {
        self.hscroll = (self.hscroll as isize + delta).max(0) as usize;
    }

    // ------------------------------------------------------------------
    // Differences
    // ------------------------------------------------------------------

    pub fn block_count(&self) -> usize {
        self.view().map_or(0, |v| v.blocks.len())
    }

    /// The difference last navigated to, if the view has not moved since.
    pub fn current_block(&self) -> Option<usize> {
        let (i, m, t) = self.nav?;
        (m == self.master && t == self.top).then_some(i)
    }

    pub fn goto_block(&mut self, i: usize) {
        let Some(b) = self.view().and_then(|v| v.blocks.get(i)).cloned() else {
            return;
        };
        let a = self.geom.anchor();
        let (side, line) = if b.r1 == b.r2 {
            (Side::Left, b.l1)
        } else {
            (Side::Right, b.r1)
        };
        self.master = side;
        self.top = (line as isize - a).clamp(0, self.max_top(side));
        self.nav = Some((i, self.master, self.top));
    }

    /// Right-side line the next / previous search starts from.
    fn reference_line(&self) -> isize {
        let t = self.top_of(Side::Right);
        if t == 0 && self.top_of(Side::Left) == 0 {
            -1
        } else {
            t + self.geom.anchor()
        }
    }

    pub fn next_diff(&mut self) {
        let next = match self.current_block() {
            Some(i) => Some(i + 1),
            None => {
                let r = self.reference_line();
                self.view()
                    .and_then(|v| v.blocks.iter().position(|b| b.r1 as isize > r))
            }
        };
        match next {
            Some(i) if i < self.block_count() => self.goto_block(i),
            _ => self.step_file(1, false),
        }
    }

    pub fn prev_diff(&mut self) {
        let prev = match self.current_block() {
            Some(i) => i.checked_sub(1),
            None => {
                let r = self.reference_line();
                self.view()
                    .and_then(|v| v.blocks.iter().rposition(|b| (b.r1 as isize) < r))
            }
        };
        match prev {
            Some(i) => self.goto_block(i),
            None => self.step_file(-1, true),
        }
    }

    /// Opens the next / previous file in tree order.
    pub fn step_file(&mut self, dir: isize, last_diff: bool) {
        let order = &self.tree.order;
        if order.is_empty() {
            return;
        }
        let pos = self
            .current
            .and_then(|c| order.iter().position(|&f| f == c));
        let n = order.len() as isize;
        let next = match pos {
            Some(p) => p as isize + dir,
            None => 0,
        };
        if !(0..n).contains(&next) {
            self.say(if dir > 0 {
                "Last difference in the last file"
            } else {
                "First difference"
            });
            return;
        }
        let idx = order[next as usize];
        self.open(idx);
        if last_diff {
            let n = self.block_count();
            if n > 0 {
                self.goto_block(n - 1);
            }
        }
    }

    // ------------------------------------------------------------------
    // Tree
    // ------------------------------------------------------------------

    pub fn keep_tree_selection_visible(&mut self) {
        let h = self.geom.tree.height.max(1) as usize;
        if self.tree_sel < self.tree_scroll {
            self.tree_scroll = self.tree_sel;
        } else if self.tree_sel >= self.tree_scroll + h {
            self.tree_scroll = self.tree_sel + 1 - h;
        }
    }

    fn tree_select(&mut self, row: usize) {
        if self.tree.rows.is_empty() {
            return;
        }
        self.tree_sel = row.min(self.tree.rows.len() - 1);
        self.keep_tree_selection_visible();
        let id = self.tree.rows[self.tree_sel];
        if let Some(f) = self.tree.nodes[id].file
            && self.current != Some(f)
        {
            self.open(f);
        }
    }

    // ------------------------------------------------------------------
    // Input
    // ------------------------------------------------------------------

    pub fn handle(&mut self, ev: Event) {
        match crate::keys::to_latin(ev) {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.key(k),
            Event::Mouse(m) => self.mouse(m),
            Event::Resize(w, h) => self.set_area(Rect::new(0, 0, w, h)),
            _ => {}
        }
    }

    fn page(&self) -> isize {
        (self.geom.body_h as isize - 2).max(1)
    }

    fn key(&mut self, k: KeyEvent) {
        self.flash = None;
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);

        if self.help {
            self.help = false;
            if matches!(
                k.code,
                KeyCode::Char('q') | KeyCode::Esc | KeyCode::Char('?') | KeyCode::F(1)
            ) {
                return;
            }
        }

        // Global keys.
        match k.code {
            KeyCode::Char('c') if ctrl => {
                self.quit = true;
                return;
            }
            KeyCode::Char('q') | KeyCode::Esc => {
                self.quit = true;
                return;
            }
            KeyCode::Char('?') | KeyCode::F(1) => {
                self.help = true;
                return;
            }
            // Ctrl+B scrolls a page up.
            KeyCode::Char('b') | KeyCode::Backspace if !ctrl => {
                if self.from_list {
                    self.back = true;
                } else {
                    self.say("This review was not opened from a repository list");
                }
                return;
            }
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Char('f') if !ctrl => {
                self.focus = if self.focus == Focus::Tree || !self.tree_width_visible() {
                    Focus::Diff
                } else {
                    Focus::Tree
                };
                return;
            }
            KeyCode::Char('t') => {
                self.show_tree = !self.show_tree;
                self.relayout();
                if !self.tree_width_visible() {
                    self.focus = Focus::Diff;
                }
                return;
            }
            KeyCode::Char('w' | 'W') => return self.set_ignore_ws(!self.ignore_ws),
            KeyCode::Char('r') => {
                if let Err(e) = self.reload() {
                    self.say(e.to_string());
                }
                return;
            }
            KeyCode::Char('F') => {
                if self.branch
                    && let Err(e) = self.reload()
                {
                    self.say(e.to_string());
                }
                return self.start_fetch();
            }
            KeyCode::Char(']') => return self.step_file(1, false),
            KeyCode::Char('[') => return self.step_file(-1, false),
            KeyCode::Right if alt => return self.step_file(1, false),
            KeyCode::Left if alt => return self.step_file(-1, false),
            KeyCode::Char('n') | KeyCode::F(7) if !shift => return self.next_diff(),
            KeyCode::Down if alt || (ctrl && shift) => return self.next_diff(),
            KeyCode::Char('N') | KeyCode::Char('p') => return self.prev_diff(),
            KeyCode::F(7) => return self.prev_diff(),
            KeyCode::Up if alt || (ctrl && shift) => return self.prev_diff(),
            KeyCode::Char('s') if self.single().is_some() => {
                return self.say("This file has one side only");
            }
            KeyCode::Char('s') => {
                self.kb_side = self.kb_side.other();
                self.say(format!(
                    "Keyboard scrolls the {} side",
                    if self.kb_side == Side::Left {
                        "left"
                    } else {
                        "right"
                    }
                ));
                return;
            }
            _ => {}
        }

        match self.focus {
            Focus::Diff => self.diff_key(k, ctrl),
            Focus::Tree => self.tree_key(k),
        }
    }

    fn diff_key(&mut self, k: KeyEvent, ctrl: bool) {
        let side = self.kb_side;
        match k.code {
            KeyCode::Char('j') | KeyCode::Down => self.scroll(side, 1),
            KeyCode::Char('k') | KeyCode::Up => self.scroll(side, -1),
            // With Ctrl or without: some hosts keep Ctrl+D to themselves.
            KeyCode::Char('d') => self.scroll(side, self.page() / 2),
            KeyCode::Char('u') => self.scroll(side, -self.page() / 2),
            KeyCode::Char('f') if ctrl => self.scroll(side, self.page()),
            KeyCode::Char('b') if ctrl => self.scroll(side, -self.page()),
            KeyCode::PageDown | KeyCode::Char(' ') => self.scroll(side, self.page()),
            KeyCode::PageUp => self.scroll(side, -self.page()),
            KeyCode::Char('g') | KeyCode::Home => self.scroll_to_end(false),
            KeyCode::Char('G') | KeyCode::End => self.scroll_to_end(true),
            KeyCode::Char('h') | KeyCode::Left => self.hscroll_by(-4),
            KeyCode::Char('l') | KeyCode::Right => self.hscroll_by(4),
            KeyCode::Char('0') => self.hscroll = 0,
            _ => {}
        }
    }

    fn tree_key(&mut self, k: KeyEvent) {
        let last = self.tree.rows.len().saturating_sub(1);
        match k.code {
            KeyCode::Char('j') | KeyCode::Down => self.tree_select(self.tree_sel + 1),
            KeyCode::Char('k') | KeyCode::Up => self.tree_select(self.tree_sel.saturating_sub(1)),
            KeyCode::PageDown => self.tree_select(self.tree_sel + self.page() as usize),
            KeyCode::PageUp => self.tree_select(self.tree_sel.saturating_sub(self.page() as usize)),
            KeyCode::Char('g') | KeyCode::Home => self.tree_select(0),
            KeyCode::Char('G') | KeyCode::End => self.tree_select(last),
            KeyCode::Char('h') | KeyCode::Left => {
                if self.tree.is_dir(self.tree_sel)
                    && self
                        .tree
                        .rows
                        .get(self.tree_sel)
                        .is_some_and(|&id| self.tree.nodes[id].expanded)
                {
                    self.tree.set_expanded(self.tree_sel, false);
                } else if let Some(p) = self.tree.parent_row(self.tree_sel) {
                    self.tree_select(p);
                }
            }
            KeyCode::Char('l') | KeyCode::Right => {
                if self.tree.is_dir(self.tree_sel) {
                    self.tree.set_expanded(self.tree_sel, true);
                } else {
                    self.focus = Focus::Diff;
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                if self.tree.is_dir(self.tree_sel) {
                    let id = self.tree.rows[self.tree_sel];
                    let exp = self.tree.nodes[id].expanded;
                    self.tree.set_expanded(self.tree_sel, !exp);
                } else {
                    self.focus = Focus::Diff;
                }
            }
            _ => {}
        }
    }

    fn mouse(&mut self, m: MouseEvent) {
        let p = Position::new(m.column, m.row);
        let shift = m.modifiers.contains(KeyModifiers::SHIFT);
        let g = self.geom;
        match m.kind {
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                let d: isize = if m.kind == MouseEventKind::ScrollDown {
                    3
                } else {
                    -3
                };
                if g.tree.contains(p) {
                    let max = self.tree.rows.len().saturating_sub(g.tree.height as usize);
                    self.tree_scroll =
                        (self.tree_scroll as isize + d).clamp(0, max as isize) as usize;
                } else if shift {
                    self.hscroll_by(d * 2);
                } else if let Some(side) = g.side_at(p) {
                    self.scroll(side, d);
                }
            }
            MouseEventKind::ScrollLeft => self.hscroll_by(-6),
            MouseEventKind::ScrollRight => self.hscroll_by(6),
            MouseEventKind::Down(MouseButton::Left) => {
                self.flash = None;
                if self.help {
                    self.help = false;
                    return;
                }
                if g.tree.contains(p) {
                    self.focus = Focus::Tree;
                    let row = self.tree_scroll + (p.y - g.tree.y) as usize;
                    if row < self.tree.rows.len() {
                        if self.tree.is_dir(row) {
                            let id = self.tree.rows[row];
                            let exp = self.tree.nodes[id].expanded;
                            self.tree_sel = row;
                            self.tree.set_expanded(row, !exp);
                        } else {
                            self.tree_select(row);
                        }
                    }
                } else if g.scrollbar.contains(p) {
                    self.focus = Focus::Diff;
                    self.dragging_scrollbar = true;
                    self.jump_scrollbar(p.y);
                } else if let Some(side) = g.side_at(p) {
                    self.focus = Focus::Diff;
                    self.kb_side = side;
                } else if g.btn_prev_diff.contains(p) {
                    self.prev_diff();
                } else if g.btn_next_diff.contains(p) {
                    self.next_diff();
                } else if g.btn_prev_file.contains(p) {
                    self.step_file(-1, false);
                } else if g.btn_next_file.contains(p) {
                    self.step_file(1, false);
                }
            }
            MouseEventKind::Drag(MouseButton::Left) if self.dragging_scrollbar => {
                self.jump_scrollbar(p.y)
            }
            MouseEventKind::Up(_) => self.dragging_scrollbar = false,
            _ => {}
        }
    }

    fn jump_scrollbar(&mut self, y: u16) {
        let sb = self.geom.scrollbar;
        if sb.height == 0 {
            return;
        }
        let side = if self.n_lines(Side::Left) > self.n_lines(Side::Right) {
            Side::Left
        } else {
            Side::Right
        };
        let frac = (y.saturating_sub(sb.y)) as f64 / sb.height as f64;
        let line = (frac * self.n_lines(side) as f64) as isize;
        self.master = side;
        self.top = (line - self.geom.body_h as isize / 2).clamp(0, self.max_top(side));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_alone_takes_the_width() {
        let area = Rect::new(0, 0, 100, 20);
        let two = Geometry::compute(area, false, 5, None);
        assert!(two.left_code.width > 0 && two.conn.width > 0 && two.right_code.width > 0);

        // New: the right side, numbers first, up to the scrollbar.
        let g = Geometry::compute(area, false, 5, Some(Side::Right));
        assert_eq!(
            (g.left_nums.width, g.left_code.width, g.conn.width),
            (0, 0, 0)
        );
        assert_eq!(
            (g.right_nums.x, g.right_nums.width, g.right_code.x),
            (0, 5, 5)
        );
        assert_eq!(g.right_code.right(), g.scrollbar.x);

        // Deleted: the left side, laid out the same way.
        let g = Geometry::compute(area, false, 5, Some(Side::Left));
        assert_eq!(
            (g.right_nums.width, g.right_code.width, g.conn.width),
            (0, 0, 0)
        );
        assert_eq!((g.left_nums.x, g.left_nums.width, g.left_code.x), (0, 5, 5));
        assert_eq!(g.left_code.right(), g.scrollbar.x);
        assert_eq!(g.side_at(Position::new(60, 5)), Some(Side::Left));

        // Beside the tree.
        let g = Geometry::compute(area, true, 5, Some(Side::Right));
        assert_eq!(g.right_nums.x, g.tree.right() + 1);
        assert_eq!(g.right_code.right(), g.scrollbar.x);
    }

    #[test]
    fn back_to_the_list() {
        let press = |from_list, code, mods| {
            let (jobs, _) = std::sync::mpsc::channel();
            let (msgs, _) = std::sync::mpsc::channel();
            let spec = Spec {
                left: Source::File("a".into()),
                right: Source::File("b".into()),
                list_args: Vec::new(),
                include_untracked: false,
            };
            let mut app = App::new(0, None, spec, Vec::new(), false, jobs, msgs);
            app.from_list = from_list;
            app.handle(Event::Key(KeyEvent::new(code, mods)));
            assert!(!app.quit);
            (app.back, app.flash.is_some())
        };
        // `и` is the key of `b` with a Russian layout on.
        for code in [KeyCode::Char('b'), KeyCode::Char('и'), KeyCode::Backspace] {
            assert_eq!(press(true, code, KeyModifiers::NONE), (true, false));
            assert_eq!(press(false, code, KeyModifiers::NONE), (false, true));
        }
        // Ctrl+B scrolls a page up.
        let ctrl_b = press(true, KeyCode::Char('b'), KeyModifiers::CONTROL);
        assert_eq!(ctrl_b, (false, false));
    }

    /// Scrolling one side a line at a time shows every line of both: where
    /// the other side has lines this one lacks, it does not jump past them.
    #[test]
    fn scrolling_shows_every_line() {
        // Left: 200 lines, of which 56..152 are gone on the right; and a
        // block of 30 lines on the right where the left has 3.
        let left: Vec<String> = (0..200).map(|i| format!("l{i}")).collect();
        let mut right: Vec<String> = left[..56].to_vec();
        right.extend(left[152..170].iter().cloned());
        right.extend((0..30).map(|i| format!("new{i}")));
        right.extend(left[173..].iter().cloned());
        for side in [Side::Left, Side::Right] {
            let (jobs, _) = std::sync::mpsc::channel();
            let (msgs, _) = std::sync::mpsc::channel();
            let spec = Spec {
                left: Source::File("a".into()),
                right: Source::File("b".into()),
                list_args: Vec::new(),
                include_untracked: false,
            };
            let mut app = App::new(0, None, spec, Vec::new(), false, jobs, msgs);
            let mut v = FileView {
                left: Arc::new(left.clone()),
                right: Arc::new(right.clone()),
                left_note: None,
                right_note: None,
                blocks: Vec::new(),
                line_block_l: Vec::new(),
                line_block_r: Vec::new(),
                map: LineMap::new(&[], 0, 0),
                hl_l: None,
                hl_r: None,
                hl_pending: 0,
                ignore_ws: false,
            };
            v.rebuild(false);
            app.views.insert(0, v);
            app.current = Some(0);
            app.geom = Geometry::compute(Rect::new(0, 0, 160, 30), false, 4, None);
            let tops = |a: &App| (a.top_of(Side::Left), a.top_of(Side::Right));
            let mut seen = tops(&app);
            for _ in 0..400 {
                app.scroll(side, 1);
                let now = tops(&app);
                assert!(
                    (now.0 - seen.0).abs() <= 1 && (now.1 - seen.1).abs() <= 1,
                    "scrolling the {side:?} side jumped from {seen:?} to {now:?}"
                );
                seen = now;
            }
            assert_eq!(seen, (app.max_top(Side::Left), app.max_top(Side::Right)));
            for _ in 0..400 {
                app.scroll(side, -1);
                let now = tops(&app);
                assert!((now.0 - seen.0).abs() <= 1 && (now.1 - seen.1).abs() <= 1);
                seen = now;
            }
            assert_eq!(seen, (0, 0));
        }
    }
}
