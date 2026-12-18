//! Choosing the repository to review, for a review opened on a folder that
//! is in none (herdr opened a level above its repositories, say).

use std::path::PathBuf;

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use crate::herdr::{self, Around, Found, Pick};
use crate::render::{fill, text, truncate_left, truncate_right, width};
use crate::theme::*;

pub enum Action {
    None,
    Quit,
    Open(PathBuf),
}

pub struct Picker {
    pub pick: Pick,
    items: Vec<Found>,
    around: Around,
    sel: usize,
    top: usize,
    /// The rows of the list on screen, for the mouse and paging.
    list: Rect,
    msg: Option<String>,
}

/// The columns of the list: how wide the repository, the branch and who
/// works there are (0: not shown), and where the branch (`fixed`) and who
/// (`who_x`) start.
#[derive(Clone, Copy)]
struct Columns {
    name_w: usize,
    branch_w: usize,
    fixed: usize,
    who_x: usize,
    who_w: usize,
}

const HINTS: &str = "Enter open   ↑ ↓ choose   r look again   q close ";

impl Picker {
    pub fn new(pick: Pick) -> Picker {
        let (items, around) = herdr::find_repos(&pick.dir, pick.workspace.as_deref(), false);
        Picker {
            pick,
            items,
            around,
            sel: 0,
            top: 0,
            list: Rect::default(),
            msg: None,
        }
    }

    /// Looks for the repositories again: the folders below are searched
    /// anew, or config.env is read again.
    fn refresh(&mut self) {
        self.look(true);
        self.msg = Some(match self.items.len() {
            1 => "1 repository".to_string(),
            n => format!("{n} repositories"),
        });
    }

    /// Fills the list, keeping the chosen repository; `again` searches the
    /// folders anew instead of taking the last search.
    fn look(&mut self, again: bool) {
        let chosen = self.items.get(self.sel).map(|f| f.root.clone());
        let (items, around) =
            herdr::find_repos(&self.pick.dir, self.pick.workspace.as_deref(), again);
        self.items = items;
        self.around = around;
        self.sel = chosen
            .and_then(|c| self.items.iter().position(|f| f.root == c))
            .unwrap_or(0);
    }

    /// Back from the review opened here: the pane is the list again, with
    /// that repository still chosen and the branches as they are now.
    pub fn come_back(&mut self) {
        self.pick.become_list();
        self.look(false);
        self.msg = None;
    }

    pub fn say(&mut self, msg: impl Into<String>) {
        self.msg = Some(msg.into());
    }

    /// The name of the repository at `i`, for messages.
    pub fn name(&self, i: usize) -> String {
        self.items
            .get(i)
            .map_or_else(String::new, |f| self.label(f))
    }

    pub fn selected(&self) -> usize {
        self.sel
    }

    fn open(&mut self, i: usize) -> Action {
        match self.items.get(i) {
            Some(f) => {
                self.sel = i;
                Action::Open(f.root.clone())
            }
            None => Action::None,
        }
    }

    fn move_to(&mut self, i: isize) {
        let last = self.items.len().saturating_sub(1) as isize;
        self.sel = i.clamp(0, last) as usize;
        self.msg = None;
    }

    pub fn handle(&mut self, ev: Event) -> Action {
        let sel = self.sel as isize;
        let page = self.list.height.max(1) as isize;
        match crate::keys::to_latin(ev) {
            Event::Key(k) if k.kind != KeyEventKind::Release => match k.code {
                KeyCode::Char('q') | KeyCode::Esc => return Action::Quit,
                KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                    return Action::Quit;
                }
                KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => self.move_to(sel + 1),
                KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => self.move_to(sel - 1),
                KeyCode::PageDown | KeyCode::Char(' ') => self.move_to(sel + page),
                KeyCode::PageUp => self.move_to(sel - page),
                KeyCode::Home | KeyCode::Char('g') => self.move_to(0),
                KeyCode::End | KeyCode::Char('G') => self.move_to(isize::MAX),
                KeyCode::Char('r') | KeyCode::Char('F') => self.refresh(),
                KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => return self.open(self.sel),
                KeyCode::Char(c @ '1'..='9') => return self.open(c as usize - '1' as usize),
                _ => {}
            },
            Event::Mouse(m) => match m.kind {
                MouseEventKind::Down(MouseButton::Left) => {
                    let l = self.list;
                    if (l.top()..l.bottom()).contains(&m.row) {
                        let i = self.top + (m.row - l.y) as usize;
                        return self.open(i);
                    }
                }
                MouseEventKind::ScrollDown => self.move_to(sel + 1),
                MouseEventKind::ScrollUp => self.move_to(sel - 1),
                _ => {}
            },
            _ => {}
        }
        Action::None
    }

    pub fn draw(&mut self, buf: &mut Buffer) {
        let area = buf.area;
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
        self.draw_toolbar(buf);
        self.draw_list(buf);
        self.draw_status(buf);
    }

    fn draw_toolbar(&self, buf: &mut Buffer) {
        let a = buf.area;
        let r = Rect::new(a.x, a.y, a.width, 1);
        fill(buf, r, PANEL_BG);
        let what = herdr::describe(&self.pick.what);
        let title = match what.is_empty() {
            true => " Review which repository?".to_string(),
            false => format!(" Review which repository? ({what})"),
        };
        let x = text(
            buf,
            r.x,
            r.y,
            r.width,
            &title,
            Style::new()
                .fg(PANEL_FG)
                .bg(PANEL_BG)
                .add_modifier(Modifier::BOLD),
        );
        let source = self.around.describe();
        // The folder gives way before where the list came from.
        let room = r.right().saturating_sub(x + 4) as usize;
        let tail = format!("  ·  {source} ");
        let right = if width(&tail) + 8 <= room {
            let place = herdr::tilde(&self.pick.dir);
            format!("{}{tail}", truncate_left(&place, room - width(&tail)))
        } else {
            truncate_right(&format!("{source} "), room)
        };
        let w = width(&right) as u16;
        text(
            buf,
            r.right().saturating_sub(w),
            r.y,
            w,
            &right,
            Style::new().fg(PANEL_DIM).bg(PANEL_BG),
        );
    }

    fn draw_list(&mut self, buf: &mut Buffer) {
        let a = buf.area;
        // A line of column names, then the list down to the status line.
        let head = Rect::new(a.x, a.y + 1, a.width, 1);
        self.list = Rect::new(a.x, a.y + 2, a.width, a.height.saturating_sub(3));
        let l = self.list;
        if self.items.is_empty() {
            let msg = "No repositories here.  r looks again";
            let s = truncate_right(msg, l.width as usize);
            let x = l.x + (l.width.saturating_sub(width(&s) as u16)) / 2;
            text(
                buf,
                x,
                l.y + l.height / 3,
                l.width,
                &s,
                Style::new().fg(PANEL_DIM),
            );
            return;
        }

        // Keep the chosen row on screen.
        let rows = l.height as usize;
        if self.sel < self.top {
            self.top = self.sel;
        } else if rows > 0 && self.sel >= self.top + rows {
            self.top = self.sel + 1 - rows;
        }

        let labels: Vec<String> = self.items.iter().map(|f| self.label(f)).collect();
        let c = self.columns(&labels, l.width as usize);
        let Columns {
            name_w,
            branch_w,
            fixed,
            who_x,
            who_w,
        } = c;

        let hs = Style::new().fg(HEADER_FG).bg(HEADER_BG);
        fill(buf, head, HEADER_BG);
        let hx = head.x;
        text(buf, hx + 5, head.y, name_w as u16, "Repository", hs);
        if branch_w > 0 {
            text(
                buf,
                hx + fixed as u16,
                head.y,
                branch_w as u16,
                "Branch",
                hs,
            );
        }
        if who_w > 0 {
            text(
                buf,
                hx + who_x as u16,
                head.y,
                who_w as u16,
                "Agents, panes",
                hs,
            );
        }

        for (row, i) in (self.top..self.items.len()).take(rows).enumerate() {
            self.draw_row(buf, i, l.y + row as u16, &labels[i], c);
        }
    }

    /// Columns: number, repository (its folder, from the one the picker
    /// is on), branch, and who works there in whatever room is left. Who
    /// and branch give way on narrow screens.
    fn columns(&self, labels: &[String], total: usize) -> Columns {
        let widest = |w: &mut dyn Iterator<Item = usize>, cap: usize| w.max().unwrap_or(0).min(cap);
        let name_w = widest(&mut labels.iter().map(|s| width(s)), 48)
            .max(10)
            .min(total.saturating_sub(6));
        let mut branch_w = widest(
            &mut self
                .items
                .iter()
                .map(|f| width(f.branch.as_deref().unwrap_or_default())),
            28,
        )
        .max(6);
        let fixed = 5 + name_w + 2;
        if fixed + branch_w > total {
            branch_w = 0;
        }
        let gap = |w: usize| if w > 0 { w + 2 } else { 0 };
        let who_x = fixed + gap(branch_w);
        let who_w = total.saturating_sub(who_x + 1);
        let anyone = self.items.iter().any(|f| !f.who.is_empty());
        let who_w = if anyone && who_w >= 8 { who_w } else { 0 };
        Columns {
            name_w,
            branch_w,
            fixed,
            who_x,
            who_w,
        }
    }

    /// The repository `i` of the list, in the row at `y`.
    fn draw_row(&self, buf: &mut Buffer, i: usize, y: u16, label: &str, c: Columns) {
        let Columns {
            name_w,
            branch_w,
            fixed,
            who_x,
            who_w,
        } = c;
        let l = self.list;
        let f = &self.items[i];
        let chosen = i == self.sel;
        let bg = if chosen { SELECTION_BG } else { EDITOR_BG };
        fill(buf, Rect::new(l.x, y, l.width, 1), bg);
        let st = |fg| Style::new().fg(fg).bg(bg);
        if i < 9 {
            text(
                buf,
                l.x + 1,
                y,
                3,
                &format!("{:>2}", i + 1),
                st(LINE_NUMBER_CHANGED),
            );
        }
        text(
            buf,
            l.x + 5,
            y,
            name_w as u16,
            &truncate_left(label, name_w),
            st(PANEL_FG).add_modifier(Modifier::BOLD),
        );
        if branch_w > 0 {
            text(
                buf,
                l.x + fixed as u16,
                y,
                branch_w as u16,
                &truncate_right(f.branch.as_deref().unwrap_or_default(), branch_w),
                st(STATUS_MODIFIED),
            );
        }
        if who_w > 0 {
            text(
                buf,
                l.x + who_x as u16,
                y,
                who_w as u16,
                &truncate_right(&f.who.join(", "), who_w),
                st(STATUS_ADDED),
            );
        }
    }

    /// A repository as the list names it: its folder from the one the
    /// picker is on, or its whole path when it is elsewhere.
    fn label(&self, f: &Found) -> String {
        let below = match f.root.strip_prefix(&self.pick.dir) {
            Ok(rel) => Some(rel.to_path_buf()),
            Err(_) => (|| {
                let root = f.root.canonicalize().ok()?;
                let base = self.pick.dir.canonicalize().ok()?;
                Some(root.strip_prefix(base).ok()?.to_path_buf())
            })(),
        };
        match below {
            Some(rel) if !rel.as_os_str().is_empty() => rel.display().to_string(),
            _ => herdr::tilde(&f.root),
        }
    }

    fn draw_status(&self, buf: &mut Buffer) {
        let a = buf.area;
        let r = Rect::new(a.x, a.bottom() - 1, a.width, 1);
        fill(buf, r, PANEL_BG);
        // Left: a message, or how to open the chosen one from a script.
        let (left, style) = match (&self.msg, self.items.get(self.sel)) {
            (Some(m), _) => (m.clone(), Style::new().fg(ACCENT).bg(PANEL_BG)),
            (None, Some(f)) => (
                // The end, with the target, matters most.
                format!("script: {}", herdr::open_command(f, &self.pick.args())),
                Style::new().fg(PANEL_DIM).bg(PANEL_BG),
            ),
            (None, None) => (String::new(), Style::new().bg(PANEL_BG)),
        };
        let hw = width(HINTS) as u16;
        let mut left_max = r.width.saturating_sub(2);
        if r.width > hw + 30 {
            text(
                buf,
                r.right() - hw,
                r.y,
                hw,
                HINTS,
                Style::new().fg(PANEL_DIM).bg(PANEL_BG),
            );
            left_max = r.width.saturating_sub(hw + 3);
        }
        let shown = match &self.msg {
            Some(_) => truncate_right(&left, left_max as usize),
            None => truncate_left(&left, left_max as usize),
        };
        text(buf, r.x + 1, r.y, left_max, &shown, style);
    }
}
