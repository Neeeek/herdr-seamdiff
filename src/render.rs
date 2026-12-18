//! Drawing: toolbar, file tree, two editors and the connector between them.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{App, Fetch, FileView, Focus, NO_BLOCK, digits};
use crate::git::{ChangedFile, FileStatus};
use crate::highlight::HlSpan;
use crate::model::{BlockKind, Side, Span};
use crate::theme::*;
use crate::unicode;

const TAB: usize = 4;
const CODE_PAD: u16 = 1;

pub fn draw(app: &mut App, buf: &mut Buffer) {
    let area = buf.area;
    app.set_area(area);
    let g = app.geom;
    fill(buf, area, EDITOR_BG);
    if area.width < 20 || area.height < 5 {
        text(
            buf,
            area.x,
            area.y,
            area.width,
            "Too small",
            Style::new().fg(PANEL_FG),
        );
        return;
    }

    draw_toolbar(app, buf);
    draw_status(app, buf);

    if g.tree.width > 0 {
        draw_tree(app, buf);
    }

    match app.view() {
        Some(v) => {
            draw_headers(app, buf);
            match app.single() {
                Some(side) => draw_editor(app, buf, v, side),
                None => {
                    draw_editor(app, buf, v, Side::Left);
                    draw_editor(app, buf, v, Side::Right);
                    draw_connector(app, buf, v);
                }
            }
            draw_scrollbar(app, buf, v);
        }
        None => {
            let r = Rect::new(
                g.left_code.x,
                g.left_code.y,
                g.scrollbar.right() - g.left_code.x,
                g.body_h,
            );
            centered(buf, r, "No changes", Style::new().fg(PANEL_DIM));
        }
    }

    if app.help {
        draw_help(buf, area);
    }
}

// ---------------------------------------------------------------------------
// Primitives
// ---------------------------------------------------------------------------

pub(crate) fn fill(buf: &mut Buffer, r: Rect, bg: Color) {
    let r = r.intersection(buf.area);
    for y in r.top()..r.bottom() {
        for x in r.left()..r.right() {
            buf[(x, y)].reset();
            buf[(x, y)].set_bg(bg);
        }
    }
}

/// Writes `s` clipped to `max` columns; returns the column after it.
pub(crate) fn text(buf: &mut Buffer, x: u16, y: u16, max: u16, s: &str, style: Style) -> u16 {
    if max == 0 || y >= buf.area.bottom() {
        return x;
    }
    buf.set_stringn(x, y, s, max as usize, style).0
}

pub(crate) fn width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

/// Keeps the end of a path: `…/controllers/UserController.java`.
pub(crate) fn truncate_left(s: &str, max: usize) -> String {
    let s = &*unicode::reveal(s);
    if width(s) <= max {
        return s.to_string();
    }
    if max <= 1 {
        return "…".chars().take(max).collect();
    }
    let mut out: Vec<&str> = Vec::new();
    let mut w = 1;
    for g in s.graphemes(true).rev() {
        let gw = width(g);
        if w + gw > max {
            break;
        }
        w += gw;
        out.push(g);
    }
    out.reverse();
    format!("…{}", out.concat())
}

pub(crate) fn truncate_right(s: &str, max: usize) -> String {
    let s = &*unicode::reveal(s);
    if width(s) <= max {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 1;
    for g in s.graphemes(true) {
        let gw = width(g);
        if w + gw > max {
            break;
        }
        w += gw;
        out.push_str(g);
    }
    out.push('…');
    out
}

fn centered(buf: &mut Buffer, r: Rect, s: &str, style: Style) {
    if r.width == 0 || r.height == 0 {
        return;
    }
    let s = truncate_right(s, r.width as usize);
    let x = r.x + (r.width - width(&s) as u16) / 2;
    let y = r.y + r.height / 3;
    text(buf, x, y, r.width, &s, style);
}

// ---------------------------------------------------------------------------
// Toolbar, status line, help
// ---------------------------------------------------------------------------

fn draw_toolbar(app: &mut App, buf: &mut Buffer) {
    let r = app.geom.toolbar;
    fill(buf, r, PANEL_BG);
    let base = Style::new().fg(PANEL_FG).bg(PANEL_BG);
    let dim = Style::new().fg(PANEL_DIM).bg(PANEL_BG);
    let btn = Style::new()
        .fg(ACCENT)
        .bg(PANEL_BG)
        .add_modifier(Modifier::BOLD);
    let max = r.right();
    let y = r.y;

    let mut x = r.x + 1;
    let button = |buf: &mut Buffer, x: &mut u16, s: &str| -> Rect {
        let start = *x;
        *x = text(buf, *x, y, max.saturating_sub(*x), s, btn);
        Rect::new(start, y, *x - start, 1)
    };
    app.geom.btn_prev_diff = button(buf, &mut x, " ↑ ");
    app.geom.btn_next_diff = button(buf, &mut x, " ↓ ");
    x = text(buf, x, y, max.saturating_sub(x), " │ ", dim);
    app.geom.btn_prev_file = button(buf, &mut x, " ← ");
    let pos = app
        .current
        .and_then(|c| app.tree.order.iter().position(|&f| f == c))
        .map_or(0, |p| p + 1);
    x = text(
        buf,
        x,
        y,
        max.saturating_sub(x),
        &format!("{pos}/{} files", app.files.len()),
        base,
    );
    app.geom.btn_next_file = button(buf, &mut x, " → ");
    x = text(buf, x, y, max.saturating_sub(x), " │ ", dim);

    let n = app.block_count();
    let diffs = match (app.current_block(), n) {
        (_, 0)
            if app
                .view()
                .is_some_and(|v| v.left_note.is_some() || v.right_note.is_some()) =>
        {
            "Contents differ".to_string()
        }
        (_, 0) => "No differences".to_string(),
        (Some(i), n) => format!("Difference {} of {n}", i + 1),
        (None, 1) => "1 difference".to_string(),
        (None, n) => format!("{n} differences"),
    };
    let x = text(buf, x, y, max.saturating_sub(x), &diffs, base);

    // Right side: what is compared and the active options. Where the
    // toolbar is too narrow, the help hint goes first, then the right-hand
    // version (the editor headers name both), then the base; the notes
    // (whitespace, a fetch that failed) stay longest.
    let left = app.spec.left.label();
    let compared = format!("{left}  ↔  {}", app.spec.right.label());
    let mut notes = String::new();
    if app.ignore_ws {
        notes.push_str("   ·  whitespace ignored");
    }
    match app.fetch {
        Fetch::Running => notes.push_str("   ·  fetching…"),
        Fetch::Failed(_) => notes.push_str("   ·  not fetched"),
        Fetch::Idle => {}
    }
    let notes_only = notes.trim_start().to_string();
    for right in [
        format!("{compared}{notes}   ?  help "),
        format!("{compared}{notes} "),
        format!("{left}{notes} "),
        format!("{notes_only} "),
    ] {
        if right.trim().is_empty() {
            continue;
        }
        let w = width(&right) as u16;
        let rx = max.saturating_sub(w);
        if rx > x + 2 {
            text(buf, rx, y, w, &right, dim);
            break;
        }
    }
}

/// Key hints on the right of the status bar; `?` lists every key.
const HINTS: &str =
    "n/N next/prev change   ]/[ next/prev file   w whitespace   t tree   ? all keys   q quit ";
/// The same for a review opened from the repository list.
const HINTS_FROM_LIST: &str = "n/N next/prev change   ]/[ next/prev file   w whitespace   t tree   \
     b repositories   ? all keys   q quit ";

fn draw_status(app: &App, buf: &mut Buffer) {
    let a = app.geom.area;
    let r = Rect::new(a.x, a.bottom() - 1, a.width, 1);
    fill(buf, r, PANEL_BG);
    let max = r.width.saturating_sub(1);

    // Left: a passing message, or else the file on screen.
    let (left, left_style) = match &app.flash {
        Some(msg) => (msg.clone(), Style::new().fg(ACCENT).bg(PANEL_BG)),
        None => {
            let label = app.file().map_or_else(String::new, |f| match f.status {
                FileStatus::Renamed if f.old_path != f.path => {
                    format!("{} → {}", f.old_path, f.path)
                }
                _ => f.path.clone(),
            });
            (label, Style::new().fg(PANEL_FG).bg(PANEL_BG))
        }
    };

    // Right: the hints, unless the screen is too narrow for them, or a
    // message needs the room for the moment it is shown.
    let hints_text = if app.from_list {
        HINTS_FROM_LIST
    } else {
        HINTS
    };
    let hw = width(hints_text) as u16;
    let room = r.width.saturating_sub(hw + 2);
    let hints = r.width > hw + 30 && (app.flash.is_none() || width(&left) as u16 <= room);
    let mut left_max = max;
    if hints {
        text(
            buf,
            r.right() - hw,
            r.y,
            hw,
            hints_text,
            Style::new().fg(PANEL_DIM).bg(PANEL_BG),
        );
        left_max = room;
    }
    let shown = if app.flash.is_some() {
        left
    } else {
        truncate_left(&left, left_max as usize)
    };
    text(buf, r.x + 1, r.y, left_max, &shown, left_style);
}

const HELP: &[(&str, &str)] = &[
    ("", "Differences"),
    ("n  F7  Alt+↓", "next difference (then next file)"),
    ("N  p  Shift+F7  Alt+↑", "previous difference"),
    ("]  [  Alt+→  Alt+←", "next / previous file"),
    ("", "Scrolling"),
    ("j k  ↑ ↓", "line"),
    ("Space  PgDn  PgUp", "page"),
    ("d u  Ctrl+D  Ctrl+U", "half a page"),
    ("g G  Home End", "top / bottom"),
    ("h l  ← →  0", "sideways, back to column 0"),
    ("s", "keyboard drives the other editor"),
    ("", "View"),
    ("f  Tab", "switch between the tree and the diff"),
    ("w", "ignore whitespace on / off"),
    ("t", "show / hide the file tree"),
    ("r", "reload the changes"),
    ("F", "fetch the base from origin, reload (--branch)"),
    ("b  Backspace", "back to the repository list it came from"),
    ("q  Esc", "close"),
    ("", "Mouse"),
    ("wheel", "scrolls the editor under the pointer"),
    ("Shift+wheel", "scrolls sideways"),
    ("click / drag", "open a file, move the scrollbar"),
];

fn draw_help(buf: &mut Buffer, area: Rect) {
    let w = 70.min(area.width.saturating_sub(4));
    let h = (HELP.len() as u16 + 4).min(area.height.saturating_sub(2));
    let r = Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    );
    fill(buf, r, PANEL_BG);
    let border = Style::new().fg(PANEL_BORDER).bg(PANEL_BG);
    for x in r.left()..r.right() {
        buf[(x, r.top())].set_symbol("─").set_style(border);
        buf[(x, r.bottom() - 1)].set_symbol("─").set_style(border);
    }
    for y in r.top()..r.bottom() {
        buf[(r.left(), y)].set_symbol("│").set_style(border);
        buf[(r.right() - 1, y)].set_symbol("│").set_style(border);
    }
    buf[(r.left(), r.top())].set_symbol("╭");
    buf[(r.right() - 1, r.top())].set_symbol("╮");
    buf[(r.left(), r.bottom() - 1)].set_symbol("╰");
    buf[(r.right() - 1, r.bottom() - 1)].set_symbol("╯");
    text(
        buf,
        r.x + 2,
        r.y,
        w - 4,
        " Keys ",
        Style::new()
            .fg(PANEL_FG)
            .bg(PANEL_BG)
            .add_modifier(Modifier::BOLD),
    );
    for (y, (k, d)) in (r.y + 2..).zip(HELP) {
        if y >= r.bottom() - 1 {
            break;
        }
        if k.is_empty() {
            text(
                buf,
                r.x + 2,
                y,
                w - 4,
                d,
                Style::new()
                    .fg(ACCENT)
                    .bg(PANEL_BG)
                    .add_modifier(Modifier::BOLD),
            );
        } else {
            text(
                buf,
                r.x + 4,
                y,
                24,
                k,
                Style::new().fg(PANEL_FG).bg(PANEL_BG),
            );
            text(
                buf,
                r.x + 29,
                y,
                w.saturating_sub(31),
                d,
                Style::new().fg(PANEL_DIM).bg(PANEL_BG),
            );
        }
    }
}

// ---------------------------------------------------------------------------
// File tree
// ---------------------------------------------------------------------------

fn status_color(s: FileStatus) -> Color {
    match s {
        FileStatus::Added | FileStatus::Copied => STATUS_ADDED,
        FileStatus::Deleted => STATUS_DELETED,
        FileStatus::Untracked => STATUS_UNTRACKED,
        FileStatus::Unmerged => STATUS_CONFLICT,
        _ => STATUS_MODIFIED,
    }
}

fn draw_tree(app: &mut App, buf: &mut Buffer) {
    let g = app.geom;
    let r = g.tree;
    let header = Rect::new(r.x, g.toolbar.y + 1, r.width, 1);
    fill(buf, header, HEADER_BG);
    fill(buf, r, PANEL_BG);
    let title = format!(" Changes  {} files", app.files.len());
    text(
        buf,
        header.x,
        header.y,
        header.width,
        &title,
        Style::new().fg(HEADER_FG).bg(HEADER_BG),
    );

    // Separator between the tree and the editors.
    let sx = r.right();
    for y in header.y..r.bottom() {
        buf[(sx, y)]
            .set_symbol("│")
            .set_style(Style::new().fg(PANEL_BORDER).bg(EDITOR_BG));
    }

    let max_scroll = app.tree.rows.len().saturating_sub(r.height as usize);
    app.tree_scroll = app.tree_scroll.min(max_scroll);
    for i in 0..r.height as usize {
        let row = app.tree_scroll + i;
        let Some(&id) = app.tree.rows.get(row) else {
            break;
        };
        let node = &app.tree.nodes[id];
        let y = r.y + i as u16;
        let selected = row == app.tree_sel;
        let bg = if selected {
            if app.focus == Focus::Tree {
                SELECTION_BG
            } else {
                SELECTION_BG_INACTIVE
            }
        } else {
            PANEL_BG
        };
        if selected {
            fill(buf, Rect::new(r.x, y, r.width, 1), bg);
        }
        let mut x = r.x + 1 + (node.depth as u16) * 2;
        let max = r.right().saturating_sub(1);
        match node.file {
            None => {
                let arrow = if node.expanded { "▾ " } else { "▸ " };
                x = text(
                    buf,
                    x,
                    y,
                    max.saturating_sub(x),
                    arrow,
                    Style::new().fg(PANEL_DIM).bg(bg),
                );
                let name = truncate_right(&node.name, max.saturating_sub(x) as usize);
                text(
                    buf,
                    x,
                    y,
                    max.saturating_sub(x),
                    &name,
                    Style::new().fg(PANEL_FG).bg(bg),
                );
            }
            Some(fi) => {
                let f = &app.files[fi];
                x += 2;
                let mut style = Style::new().fg(status_color(f.status)).bg(bg);
                if f.status == FileStatus::Deleted {
                    style = style.add_modifier(Modifier::CROSSED_OUT);
                }
                let name = truncate_right(&node.name, max.saturating_sub(x) as usize);
                x = text(buf, x, y, max.saturating_sub(x), &name, style);
                if f.status == FileStatus::Renamed && f.old_path != f.path {
                    let old = f.old_path.rsplit('/').next().unwrap_or(&f.old_path);
                    if old != node.name {
                        let s = format!(" ← {}", unicode::reveal(old));
                        text(
                            buf,
                            x,
                            y,
                            max.saturating_sub(x),
                            &s,
                            Style::new().fg(PANEL_DIM).bg(bg),
                        );
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Editors
// ---------------------------------------------------------------------------

fn draw_headers(app: &App, buf: &mut Buffer) {
    let g = app.geom;
    let y = g.toolbar.y + 1;
    let left = Rect::new(g.left_code.x, y, g.left_code.width + g.left_nums.width, 1);
    let mid = Rect::new(g.conn.x, y, g.conn.width, 1);
    let right = Rect::new(
        g.right_nums.x,
        y,
        g.right_nums.width + g.right_code.width + g.scrollbar.width,
        1,
    );
    for r in [left, mid, right] {
        fill(buf, r, HEADER_BG);
    }
    let Some(f) = app.file() else { return };
    if let Some(side) = app.single() {
        return draw_single_header(app, buf, f, side);
    }
    let focus_mark = |side: Side| app.focus == Focus::Diff && app.kb_side == side;
    for (r, side, label, path, missing) in [
        (
            left,
            Side::Left,
            app.spec.left.label(),
            &f.old_path,
            !f.status.has_left(),
        ),
        (
            right,
            Side::Right,
            app.spec.right.label(),
            &f.path,
            !f.status.has_right(),
        ),
    ] {
        let mut x = r.x;
        if focus_mark(side) {
            buf[(x, y)]
                .set_symbol("▎")
                .set_style(Style::new().fg(ACCENT).bg(HEADER_BG));
        }
        x += 1;
        let max = r.right().saturating_sub(1);
        x = text(
            buf,
            x,
            y,
            max.saturating_sub(x),
            &label,
            Style::new().fg(PANEL_FG).bg(HEADER_BG),
        );
        let note = if missing {
            Some(
                if side == Side::Left {
                    "(new file)"
                } else {
                    "(deleted)"
                }
                .to_string(),
            )
        } else if side == Side::Right && path == &f.old_path {
            None
        } else {
            Some(path.clone())
        };
        if let Some(n) = note {
            x += 2;
            let n = truncate_left(&n, max.saturating_sub(x) as usize);
            text(
                buf,
                x,
                y,
                max.saturating_sub(x),
                &n,
                Style::new().fg(HEADER_FG).bg(HEADER_BG),
            );
        }
    }
}

/// The tint behind the lines of a file shown alone: green when it is new,
/// red when it is deleted.
fn single_tint(side: Side) -> Color {
    match side {
        Side::Left => DELETED_FILE_BG,
        Side::Right => NEW_FILE_BG,
    }
}

/// What the header of a file shown alone says: its label, the label's
/// color (the tree's, but red when deleted) and a note on where a copy came
/// from.
fn single_label(f: &ChangedFile) -> (&'static str, Color, Option<String>) {
    match f.status {
        FileStatus::Deleted => ("DELETED FILE", LABEL_DELETED, None),
        FileStatus::Untracked => ("NEW FILE (untracked)", STATUS_UNTRACKED, None),
        FileStatus::Copied => (
            "NEW FILE",
            STATUS_ADDED,
            Some(format!("a copy of {}", f.old_path)),
        ),
        _ => ("NEW FILE", STATUS_ADDED, None),
    }
}

/// The header of a file shown alone: a label that says it is new or
/// deleted (and whether git knows a new one yet), its path, a note for a
/// copied file and, on the right, the only version it is in, which is why it
/// is alone. The label always shows; then the path, the note and the version,
/// as room allows.
fn draw_single_header(app: &App, buf: &mut Buffer, f: &ChangedFile, side: Side) {
    let g = app.geom;
    let (nums, code, version, path) = match side {
        Side::Left => (g.left_nums, g.left_code, app.spec.left.label(), &f.old_path),
        Side::Right => (g.right_nums, g.right_code, app.spec.right.label(), &f.path),
    };
    let y = g.toolbar.y + 1;
    let r = Rect::new(nums.x, y, nums.width + code.width + g.scrollbar.width, 1);
    fill(buf, r, HEADER_BG);
    if app.focus == Focus::Diff {
        buf[(r.x, y)]
            .set_symbol("▎")
            .set_style(Style::new().fg(ACCENT).bg(HEADER_BG));
    }
    let max = r.right().saturating_sub(1);
    let (label, color, note) = single_label(f);
    let x = text(
        buf,
        r.x + 1,
        y,
        max.saturating_sub(r.x + 1),
        &format!(" {label} "),
        Style::new()
            .fg(LABEL_FG)
            .bg(color)
            .add_modifier(Modifier::BOLD),
    ) + 2;

    let room = max.saturating_sub(x) as usize;
    let note = note.map(|n| format!("  ·  {}", unicode::reveal(&n)));
    let only = format!("only in {version}");
    let pw = width(&unicode::reveal(path));
    let nw = note.as_deref().map_or(0, width);
    let show_note = pw + nw <= room;
    let used = pw + if show_note { nw } else { 0 };
    let show_only = used + 3 + width(&only) <= room;

    let x = text(
        buf,
        x,
        y,
        max.saturating_sub(x),
        &truncate_left(path, room),
        Style::new().fg(PANEL_FG).bg(HEADER_BG),
    );
    let dim = Style::new().fg(HEADER_FG).bg(HEADER_BG);
    if let Some(n) = note.filter(|_| show_note) {
        text(buf, x, y, max.saturating_sub(x), &n, dim);
    }
    if show_only {
        let w = width(&only) as u16;
        text(buf, max - w, y, w, &only, dim);
    }
}

fn draw_editor(app: &App, buf: &mut Buffer, v: &FileView, side: Side) {
    let g = app.geom;
    let (code, nums) = match side {
        Side::Left => (g.left_code, g.left_nums),
        Side::Right => (g.right_code, g.right_nums),
    };
    let lines = v.lines(side);
    let line_block = v.line_block(side);
    let hl = v.highlight(side);
    let top = app.top_of(side);
    let d = digits(lines.len().max(v.lines(side.other()).len())).max(3) as usize;
    // A file shown alone is new or deleted throughout: plain code on a light
    // tint reads better than every line in the color of a change, and the
    // tint still says which it is.
    let tint = app.single().map(single_tint);

    for row in 0..g.body_h {
        let y = code.y + row;
        let ln = top + row as isize;
        if ln < 0 || ln as usize >= lines.len() {
            continue;
        }
        let ln = ln as usize;
        let bi = line_block[ln];
        let (bg, inline_bg, changed, inline) = if let Some(t) = tint {
            (t, t, false, None)
        } else if bi == NO_BLOCK {
            (EDITOR_BG, EDITOR_BG, false, None)
        } else {
            let b = &v.blocks[bi as usize];
            let c = colors(b.kind);
            let spans = match side {
                Side::Left => b.inline_l.get(ln - b.l1),
                Side::Right => b.inline_r.get(ln - b.r1),
            };
            (c.line, c.inline, true, spans.map(Vec::as_slice))
        };

        // Line number, padded by one column on both sides.
        fill(buf, Rect::new(nums.x, y, nums.width, 1), bg);
        let num = format!(" {:>d$} ", ln + 1);
        let fg = if changed {
            LINE_NUMBER_CHANGED
        } else {
            LINE_NUMBER
        };
        let nx = nums.right().saturating_sub(width(&num) as u16).max(nums.x);
        text(
            buf,
            nx,
            y,
            nums.right() - nx,
            &num,
            Style::new().fg(fg).bg(bg),
        );

        let spans = hl.and_then(|h| h.get(ln)).map(Vec::as_slice).unwrap_or(&[]);
        draw_code(
            buf,
            code,
            y,
            &lines[ln],
            spans,
            inline.unwrap_or(&[]),
            bg,
            inline_bg,
            app.hscroll,
        );
    }

    if tint.is_none() {
        draw_insertion_marks(buf, v, side, code, nums, top, g.body_h);
    }

    // Notes for files that cannot be shown as text.
    let note = match side {
        Side::Left => v.left_note.as_deref(),
        Side::Right => v.right_note.as_deref(),
    };
    if let Some(n) = note {
        centered(
            buf,
            Rect::new(code.x, code.y, code.width + nums.width, g.body_h),
            n,
            Style::new().fg(PANEL_DIM).bg(EDITOR_BG),
        );
    }
}

/// Where lines were added on the other side, this side marks the insertion
/// point with a thin line: an underline of the line above.
fn draw_insertion_marks(
    buf: &mut Buffer,
    v: &FileView,
    side: Side,
    code: Rect,
    nums: Rect,
    top: isize,
    body_h: u16,
) {
    for b in &v.blocks {
        let (start, len) = match side {
            Side::Left => (b.l1, b.l2 - b.l1),
            Side::Right => (b.r1, b.r2 - b.r1),
        };
        if len != 0 {
            continue;
        }
        let color = colors(b.kind).marker;
        let rel = start as isize - top;
        if rel < 0 || rel > body_h as isize {
            continue;
        }
        let x0 = code.left().min(nums.left());
        let x1 = code.right().max(nums.right());
        if rel == 0 {
            // At the very top there is no line above: mark the gutter only.
            for x in nums.left()..nums.right() {
                buf[(x, code.y)].set_symbol("▔").set_fg(color);
            }
            continue;
        }
        let y = code.y + (rel - 1) as u16;
        let underline = Style::new()
            .add_modifier(Modifier::UNDERLINED)
            .underline_color(color);
        for x in x0..x1 {
            buf[(x, y)].set_style(underline);
        }
    }
}

/// One line of code with syntax colors, changed words and tabs expanded.
#[allow(clippy::too_many_arguments)]
fn draw_code(
    buf: &mut Buffer,
    area: Rect,
    y: u16,
    line: &str,
    hl: &[HlSpan],
    inline: &[Span],
    bg: Color,
    inline_bg: Color,
    hscroll: usize,
) {
    fill(buf, Rect::new(area.x, y, area.width, 1), bg);
    if area.width <= CODE_PAD {
        return;
    }
    let x0 = area.x + CODE_PAD;
    let avail = (area.width - CODE_PAD) as usize;
    let (mut hi, mut ii) = (0, 0);
    let mut col = 0usize;
    for (i, g) in line.grapheme_indices(true) {
        if col >= hscroll + avail {
            break;
        }
        while hi < hl.len() && hl[hi].end <= i {
            hi += 1;
        }
        while ii < inline.len() && inline[ii].end <= i {
            ii += 1;
        }
        let (fg, modifier) = match hl.get(hi) {
            Some(s) if s.start <= i => (s.fg, s.modifier),
            _ => (EDITOR_FG, Modifier::empty()),
        };
        let cbg = match inline.get(ii) {
            Some(s) if s.start <= i => inline_bg,
            _ => bg,
        };
        let style = Style::new().fg(fg).bg(cbg).add_modifier(modifier);

        let tab = TAB - col % TAB;
        let mut put = |sym: &str, w: usize, style: Style| {
            place(buf, x0, y, hscroll, avail, col, sym, w, style);
            col += w;
        };
        if g == "\t" {
            put("\t", tab, style);
        } else if g.chars().any(char::is_control) {
            put("·", 1, style);
        } else if unicode::hides_something(g) {
            // Make it visible: the reviewer must see what the compiler sees.
            let mark = Style::new().fg(INVISIBLE_FG).bg(INVISIBLE_BG);
            for (j, c) in g.char_indices() {
                if let Some(name) = unicode::invisible_name(c) {
                    for k in 0..name.len() {
                        put(&name[k..k + 1], 1, mark);
                    }
                } else if UnicodeWidthChar::width(c).unwrap_or(0) > 0 {
                    let w = UnicodeWidthChar::width(c).unwrap_or(1);
                    put(&g[j..j + c.len_utf8()], w, style);
                }
            }
        } else {
            match width(g) {
                0 => {}
                w => put(g, w, style),
            }
        }
    }
}

/// Puts one grapheme of code at column `col` of the visible window.
#[allow(clippy::too_many_arguments)]
fn place(
    buf: &mut Buffer,
    x0: u16,
    y: u16,
    hscroll: usize,
    avail: usize,
    col: usize,
    sym: &str,
    w: usize,
    style: Style,
) {
    let fits = col >= hscroll && col + w <= hscroll + avail;
    if fits && sym != "\t" {
        let x = x0 + (col - hscroll) as u16;
        buf[(x, y)].set_symbol(sym).set_style(style);
        // Cells hidden behind a wide character.
        for k in 1..w as u16 {
            buf[(x + k, y)].reset();
            buf[(x + k, y)].set_style(style);
        }
    } else {
        // Tabs, and wide characters cut by an edge, become spaces.
        for c in col.max(hscroll)..(col + w).min(hscroll + avail) {
            buf[(x0 + (c - hscroll) as u16, y)]
                .set_symbol(" ")
                .set_style(style);
        }
    }
}

// ---------------------------------------------------------------------------
// Connector
// ---------------------------------------------------------------------------

/// Lower blocks, from empty to full, in eighths of a cell.
const LOWER: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];

/// The glyph for a cell whose eighths `lo..hi` (0 = top) belong to the band.
fn band_cell(lo: i64, hi: i64, band: Color, bg: Color) -> (&'static str, Color, Color) {
    match (lo, hi) {
        (0, 8) => (" ", band, band),
        (lo, 8) => (LOWER[(8 - lo) as usize], band, bg),
        // The band holds the top: paint the free bottom part in the background color.
        (0, hi) => (LOWER[(8 - hi) as usize], bg, band),
        (lo, hi) if hi - lo >= 4 => {
            if lo + hi < 8 {
                ("▀", band, bg)
            } else {
                ("▄", band, bg)
            }
        }
        (lo, hi) => match lo + hi {
            ..=4 => ("▔", band, bg),
            12.. => ("▁", band, bg),
            _ => ("─", band, bg),
        },
    }
}

fn draw_connector(app: &App, buf: &mut Buffer, v: &FileView) {
    let r = app.geom.conn;
    if r.width == 0 || r.height == 0 {
        return;
    }
    let top_l = app.top_of(Side::Left);
    let top_r = app.top_of(Side::Right);
    let h = r.height as f64;
    let w = r.width as usize;
    for b in &v.blocks {
        let a1 = (b.l1 as isize - top_l) as f64;
        let a2 = (b.l2 as isize - top_l) as f64;
        let b1 = (b.r1 as isize - top_r) as f64;
        let b2 = (b.r2 as isize - top_r) as f64;
        if (a2 < 0.0 && b2 < 0.0) || (a1 > h && b1 > h) {
            continue;
        }
        let band = colors(b.kind).band;
        for c in 0..w {
            // An S-curve from the left editor to the right one.
            let t = (c as f64 + 0.5) / w as f64;
            let e = t * t * (3.0 - 2.0 * t);
            let top = a1 + (b1 - a1) * e;
            let bot = a2 + (b2 - a2) * e;
            let t8 = (top * 8.0).round() as i64;
            let b8 = ((bot * 8.0).round() as i64).max(t8 + 1);
            let first = t8.div_euclid(8).max(0);
            let last = (b8 - 1).div_euclid(8).min(r.height as i64 - 1);
            for row in first..=last {
                let lo = (t8 - row * 8).clamp(0, 8);
                let hi = (b8 - row * 8).clamp(0, 8);
                if hi <= lo {
                    continue;
                }
                let (sym, fg, bg) = band_cell(lo, hi, band, EDITOR_BG);
                let cell = &mut buf[(r.x + c as u16, r.y + row as u16)];
                cell.set_symbol(sym).set_fg(fg).set_bg(bg);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Scrollbar with change marks
// ---------------------------------------------------------------------------

fn draw_scrollbar(app: &App, buf: &mut Buffer, v: &FileView) {
    let r = app.geom.scrollbar;
    if r.width == 0 || r.height == 0 {
        return;
    }
    let side = if v.left.len() > v.right.len() {
        Side::Left
    } else {
        Side::Right
    };
    let n = v.lines(side).len().max(1) as f64;
    let h = r.height as f64;
    let top = app.top_of(side) as f64;
    let thumb_a = (top / n * h).floor() as i64;
    let thumb_b = (((top + h) / n * h).ceil() as i64).max(thumb_a + 1);
    let mut marks: Vec<Option<Color>> = vec![None; r.height as usize];
    let rank = |k: BlockKind| match k {
        BlockKind::Modify => 3,
        BlockKind::Insert => 2,
        BlockKind::Delete => 1,
    };
    let mut ranks = vec![0; r.height as usize];
    // A file shown alone is one change from end to end: no marks.
    for b in v.blocks.iter().filter(|_| app.single().is_none()) {
        let (s, e) = match side {
            Side::Left => (b.l1, b.l2),
            Side::Right => (b.r1, b.r2),
        };
        let ra = ((s as f64 / n) * h).floor() as usize;
        let rb = (((e as f64 / n) * h).ceil() as usize).max(ra + 1);
        for row in ra..rb.min(r.height as usize) {
            if rank(b.kind) > ranks[row] {
                ranks[row] = rank(b.kind);
                marks[row] = Some(colors(b.kind).marker);
            }
        }
    }
    for (i, mark) in marks.iter().enumerate() {
        let in_thumb = (thumb_a..thumb_b).contains(&(i as i64));
        let bg = if in_thumb { SCROLL_THUMB } else { SCROLL_TRACK };
        let cell = &mut buf[(r.x, r.y + i as u16)];
        match mark {
            Some(c) => cell.set_symbol("▐").set_fg(*c).set_bg(bg),
            None => cell.set_symbol(" ").set_bg(bg),
        };
    }
}
