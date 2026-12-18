//! Snapshot tests: the viewer runs on a small repository made here, renders
//! one frame (`--snapshot <file>.cells`, after the keys given) and the frame
//! is compared with the one stored in `tests/snapshots/`.
//!
//! A frame holds the text and a map of the background colors (see
//! `snapshot::to_cells`). After a change that is meant to alter the screen,
//! run `cargo insta review` (or `INSTA_UPDATE=always cargo test`) and check
//! the new frames before keeping them.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Where everything here lives, emptied once a run; it is `HOME` too, so
/// paths show as `~/...`.
fn root() -> PathBuf {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("snapshots");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    })
    .clone()
}

/// A command that sees nothing of the person running the tests: no git
/// configuration, no herdr, no terminal settings.
fn clean(program: impl AsRef<std::ffi::OsStr>, home: &Path) -> Command {
    // A `seamdiff` on PATH: messages then name it so, wherever the build is.
    let bin = home.join("bin");
    if !bin.join("seamdiff").is_file() {
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("seamdiff"), "").unwrap();
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path =
        std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path))).unwrap();
    let mut c = Command::new(program);
    c.env_clear()
        .env("PATH", path)
        .env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Test Author")
        .env("GIT_AUTHOR_EMAIL", "author@example.com")
        .env("GIT_AUTHOR_DATE", "2026-01-01T12:00:00Z")
        .env("GIT_COMMITTER_NAME", "Test Author")
        .env("GIT_COMMITTER_EMAIL", "author@example.com")
        .env("GIT_COMMITTER_DATE", "2026-01-01T12:00:00Z");
    c
}

fn git(dir: &Path, args: &[&str]) {
    let out = clean("git", &root())
        .current_dir(dir)
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn write(dir: &Path, path: &str, text: impl AsRef<[u8]>) {
    let p = dir.join(path);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

/// The catalog: long enough to scroll, with changes at the start, in the
/// middle and at the end.
fn catalog(edit: bool) -> String {
    let mut out = String::from("// Products sold in the shop.\n\nexport const items = [\n");
    for i in 1..=240 {
        if edit && i == 10 {
            for j in 0..30 {
                out.push_str(&format!(
                    "  {{ id: {}, name: \"Bundle {j}\", price: {} }},\n",
                    1000 + j,
                    50 + j
                ));
            }
        }
        if edit && (120..126).contains(&i) {
            out.push_str(&format!(
                "  {{ id: {i}, name: \"Item {i}\", price: {}, stock: {} }},\n",
                i * 3 + 1,
                i % 7
            ));
            continue;
        }
        if edit && (200..225).contains(&i) {
            continue;
        }
        out.push_str(&format!(
            "  {{ id: {i}, name: \"Item {i}\", price: {} }},\n",
            i * 3
        ));
    }
    out.push_str("];\n");
    out
}

const CART: &str = "\
import { items } from \"./catalog\";

export interface Line {
  id: number;
  count: number;
}

export function total(lines: Line[]): number {
  let sum = 0;
  for (const line of lines) {
    const item = items.find((i) => i.id === line.id);
    if (item) {
      sum += item.price * line.count;
    }
  }
  return sum;
}
";

const CART_ON_BRANCH: &str = "\
import { items } from \"./catalog\";
import { coupon } from \"./coupon\";

export interface Line {
  id: number;
  count: number;
}

export function total(lines: Line[]): number {
  let sum = 0;
  for (const line of lines) {
    const item = items.find((i) => i.id === line.id);
    if (item) {
      sum += item.price * line.count;
    }
  }
  return coupon(sum);
}
";

const CART_EDITED: &str = "\
import { items } from \"./catalog\";
import { coupon } from \"./coupon\";
import { discount } from \"./discount\";

export interface Line {
    id: number;
    count: number;
}

export function total(lines: Line[], member: boolean): number {
  let sum = 0;
  for (const line of lines) {
    const product = items.find((i) => i.id === line.id);
    if (product) {
      sum += product.price * line.count;
    }
  }
  return discount(coupon(sum), member);
}

export function count(lines: Line[]): number {
  return lines.reduce((n, line) => n + line.count, 0);
}
";

/// The repository the tests look at, made once per run:
///
/// * `main`: one commit;
/// * `feature/cart` (checked out): one commit more, changing `src/cart.ts`
///   and adding `src/coupon.ts`;
/// * staged: a new `src/discount.ts`, a changed `docs/delivery.md`;
/// * not staged: `src/cart.ts` (words, indentation, new lines), the deleted
///   `src/legacy.ts`, `src/catalog.ts` (an insertion, a change, a deletion),
///   a changed binary `assets/logo.bin`;
/// * untracked: `src/validate.ts`.
fn shop() -> &'static Path {
    static SHOP: OnceLock<PathBuf> = OnceLock::new();
    SHOP.get_or_init(|| {
        let dir = root().join("shop");
        fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        write(&dir, "README.md", "# Shop\n\nA small shop.\n");
        write(&dir, "src/cart.ts", CART);
        write(&dir, "src/catalog.ts", catalog(false));
        write(
            &dir,
            "src/legacy.ts",
            "// Old prices, kept for the archive.\nexport const old = 1;\n",
        );
        write(
            &dir,
            "docs/delivery.md",
            "# Delivery\n\nOrders ship within two days.\nPickup is free.\n",
        );
        write(&dir, "assets/logo.bin", [0u8, 1, 2, 3, 0, 255, 0, 7]);
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-q", "-m", "Start the shop"]);

        git(&dir, &["checkout", "-q", "-b", "feature/cart"]);
        write(&dir, "src/cart.ts", CART_ON_BRANCH);
        write(
            &dir,
            "src/coupon.ts",
            "export function coupon(sum: number): number {\n  return sum > 100 ? sum - 10 : sum;\n}\n",
        );
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-q", "-m", "Take coupons"]);

        write(
            &dir,
            "src/discount.ts",
            "export function discount(sum: number, member: boolean): number {\n  return member ? sum * 0.95 : sum;\n}\n",
        );
        write(
            &dir,
            "docs/delivery.md",
            "# Delivery\n\nOrders ship within one day.\nPickup is free.\nCouriers call ahead.\n",
        );
        git(&dir, &["add", "src/discount.ts", "docs/delivery.md"]);

        write(&dir, "src/cart.ts", CART_EDITED);
        write(&dir, "src/catalog.ts", catalog(true));
        fs::remove_file(dir.join("src/legacy.ts")).unwrap();
        write(&dir, "assets/logo.bin", [0u8, 1, 2, 4, 0, 255, 0, 9, 9]);
        write(
            &dir,
            "src/validate.ts",
            "export function valid(count: number): boolean {\n  return count > 0 && count < 100;\n}\n",
        );
        dir
    })
}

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

/// A repository with the long catalog alone, changed at the start, in the
/// middle and at the end: for scrolling.
fn catalog_frame(keys: &str) -> String {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    let dir = DIR.get_or_init(|| {
        let dir = root().join("catalog");
        fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        write(&dir, "catalog.ts", catalog(false));
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-q", "-m", "Catalog"]);
        write(&dir, "catalog.ts", catalog(true));
        dir
    });
    frame(dir, &[], keys, "160x40")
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
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    let dir = DIR.get_or_init(|| {
        let dir = root().join("projects");
        for name in ["alpha", "beta"] {
            let repo = dir.join(name);
            fs::create_dir_all(&repo).unwrap();
            git(&repo, &["init", "-q", "-b", "main"]);
            write(&repo, "a.txt", "a\n");
            git(&repo, &["add", "-A"]);
            git(&repo, &["commit", "-q", "-m", "A"]);
        }
        write(&dir.join("beta"), "a.txt", "b\n");
        dir
    });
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
