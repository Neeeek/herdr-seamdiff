//! Snapshot tests: the viewer runs on a small repository made here, renders
//! one frame (`--snapshot <file>.cells`, after the keys given) and the frame
//! is compared with the one stored in `tests/snapshots/`.
//!
//! A frame holds the text and a map of the background colors (see
//! `snapshot::to_cells`). After a change that is meant to alter the screen,
//! run `cargo insta review` (or `INSTA_UPDATE=always cargo test`) and check
//! the new frames before keeping them.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::*;

/// Runs the viewer and returns the frame it renders.
fn frame(dir: &Path, args: &[&str], keys: &str, size: &str) -> String {
    frame_with(dir, args, keys, size, &[])
}

fn frame_with(dir: &Path, args: &[&str], keys: &str, size: &str, env: &[(&str, &str)]) -> String {
    static N: AtomicUsize = AtomicUsize::new(0);
    let out_dir = root().join("frames");
    fs::create_dir_all(&out_dir).unwrap();
    let out = out_dir.join(format!("{}.cells", N.fetch_add(1, Ordering::Relaxed)));
    let mut cmd = clean(env!("CARGO_BIN_EXE_seamdiff"), &root());
    cmd.current_dir(dir)
        .args(args)
        .args(["--snapshot".as_ref(), out.as_os_str()])
        .args(["--size", size]);
    if !keys.is_empty() {
        cmd.args(["--keys", keys]);
    }
    cmd.envs(env.iter().copied());
    let res = cmd.output().expect("seamdiff runs");
    assert!(
        res.status.success(),
        "seamdiff {args:?} failed: {}",
        String::from_utf8_lossy(&res.stderr)
    );
    fs::read_to_string(&out).unwrap()
}

macro_rules! shot {
    ($name:ident, $args:expr, $keys:expr) => {
        shot!($name, $args, $keys, "160x40");
    };
    ($name:ident, $args:expr, $keys:expr, $size:expr) => {
        #[test]
        fn $name() {
            insta::assert_snapshot!(frame(shop(), &$args, $keys, $size));
        }
    };
}

// The working tree against HEAD, file by file (the tree sorts them:
// assets/logo.bin, docs/delivery.md, src/cart.ts, src/catalog.ts,
// src/discount.ts, src/legacy.ts, src/validate.ts).
shot!(worktree_first_file, [], "");
shot!(worktree_second_file, [], "]");
shot!(worktree_third_file, [], "] ]");
shot!(worktree_fourth_file, [], "] ] ]");
shot!(worktree_fifth_file, [], "] ] ] ]");
shot!(worktree_sixth_file, [], "] ] ] ] ]");
shot!(worktree_seventh_file, [], "] ] ] ] ] ]");
shot!(worktree_last_file_back, [], "[");

// Changes inside a text file (`src/cart.ts`, third in the tree).
shot!(cart_next_change, [], "] ] n");
shot!(cart_next_change_twice, [], "] ] n n");
shot!(cart_ignore_whitespace, [], "] ] w");
shot!(cart_scroll_sideways, [], "] ] l l");
shot!(cart_narrow, [], "] ]", "80x24");

// Options and panels.
shot!(prev_change_wraps, [], "N");
shot!(help, [], "?");
shot!(tree_hidden, [], "t");
shot!(tree_focus_moves, [], "tab j j enter");
shot!(cyrillic_layout, [], "т");
shot!(narrow, [], "", "80x24");
shot!(wide_and_short, [], "", "220x16");

// The pointer on the shop: the tree's rows start at row 2 (assets, logo.bin,
// docs, delivery.md, src, cart.ts, ...); the toolbar's buttons are at
// columns 2 (previous change), 5 (next change), 11 (previous file) and 23
// (next file).
shot!(click_tree_file, [], "click:10,7");
shot!(click_tree_folder_folds, [], "click:5,2");
shot!(click_next_file, [], "click:23,0");
shot!(click_prev_file, [], "] ] click:11,0");
shot!(click_next_change, [], "click:5,0");
shot!(click_prev_change, [], "] ] n n click:2,0");
shot!(click_closes_help, [], "? click:80,20");

// Other comparisons.
shot!(staged, ["--staged"], "");
shot!(staged_second_file, ["--staged"], "]");
shot!(branch, ["--branch"], "");
shot!(range, ["main..feature/cart"], "");
shot!(range_merge_base, ["main...feature/cart"], "");
shot!(two_revisions, ["feature/cart", "main"], "");
shot!(one_revision, ["main"], "");

/// The long catalog alone, for scrolling.
fn catalog_frame(keys: &str) -> String {
    frame(long_repo(), &[], keys, "160x40")
}

macro_rules! long {
    ($name:ident, $keys:expr) => {
        #[test]
        fn $name() {
            insta::assert_snapshot!(catalog_frame($keys));
        }
    };
}

long!(long_top, "");
long!(long_next_change, "n");
long!(long_second_change, "n n");
long!(long_third_change, "n n n");
long!(long_prev_change_from_top, "N");
long!(long_lines, "j j j");
long!(long_page, "pgdn");
long!(long_pages, "pgdn pgdn pgdn");
long!(long_half_pages, "d d u");
long!(long_end, "G");
long!(long_end_and_home, "G g");
long!(long_left_side, "s pgdn");
long!(long_left_side_lines, "s j j j j j");
long!(long_scroll_back_from_end, "G pgup");

// The pointer on the long file: the left editor spans columns 1 to 73, the
// right one 86 to 158, the scroll bar is column 159, rows 2 to 38.
long!(long_wheel_left_side, "wheel-down:40,20 wheel-down:40,20");
long!(long_wheel_right_side, "wheel-down:120,20 wheel-down:120,20");
long!(long_wheel_back_up, "pgdn wheel-up:40,20");
long!(long_shift_wheel_sideways, "shift-wheel-down:40,20");
long!(long_wheel_right, "wheel-right:40,20");
long!(long_scrollbar_click, "click:159,30");
long!(
    long_scrollbar_drag,
    "press:159,10 drag:159,25 drag:159,35 release:159,35"
);
long!(long_drag_without_press, "drag:159,30");
long!(long_click_picks_keyboard_side, "click:40,20 j j j");

/// Two files compared with `--files`, outside any repository.
fn files_frame(keys: &str) -> String {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    let dir = DIR.get_or_init(|| {
        let dir = root().join("pair");
        write(&dir, "old/cart.ts", CART);
        write(&dir, "new/cart.ts", CART_EDITED);
        dir
    });
    frame(
        dir,
        &["--files", "old/cart.ts", "new/cart.ts"],
        keys,
        "160x40",
    )
}

#[test]
fn files_pair() {
    insta::assert_snapshot!(files_frame(""));
}

#[test]
fn files_pair_next_change() {
    insta::assert_snapshot!(files_frame("n n"));
}

#[test]
fn files_pair_ignore_whitespace() {
    insta::assert_snapshot!(files_frame("w"));
}

#[test]
fn nothing_changed() {
    let dir = root().join("clean");
    fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    write(&dir, "notes.txt", "one\ntwo\n");
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "Notes"]);
    insta::assert_snapshot!(frame(&dir, &[], "", "100x20"));
}

#[test]
fn no_commits_yet() {
    let dir = root().join("fresh");
    fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    write(&dir, "hello.txt", "hello\n");
    insta::assert_snapshot!(frame(&dir, &[], "", "100x20"));
}

/// A folder holding repositories, opened from herdr: the list to pick from.
fn list_frame(keys: &str) -> String {
    let dir = projects();
    let cwd = dir.to_str().unwrap();
    frame_with(
        dir,
        &[],
        keys,
        "100x20",
        &[("SEAMDIFF_PICK", "{}"), ("SEAMDIFF_CWD", cwd)],
    )
}

#[test]
fn repository_list() {
    insta::assert_snapshot!(list_frame(""));
}

#[test]
fn repository_list_down() {
    insta::assert_snapshot!(list_frame("j"));
}

#[test]
fn repository_list_wheel() {
    insta::assert_snapshot!(list_frame("wheel-down:20,5"));
}
