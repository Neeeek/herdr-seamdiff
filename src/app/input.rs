//! Input: what keys and the pointer do.

use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};

use super::{App, Focus};
use crate::model::Side;

impl App {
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
    use crate::git::{Source, Spec};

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
}
