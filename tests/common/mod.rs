//! What the integration tests share: a clean environment for the commands
//! they run, and the repositories they look at.

#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Where everything here lives, emptied once a run; it is `HOME` too, so
/// paths show as `~/...`.
pub fn root() -> PathBuf {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(env!("CARGO_CRATE_NAME"));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    })
    .clone()
}

/// A command that sees nothing of the person running the tests: no git
/// configuration, no herdr, no terminal settings.
pub fn clean(program: impl AsRef<std::ffi::OsStr>, home: &Path) -> Command {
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
        // No herdr: the one on PATH, if any, is never run.
        .env("HERDR_BIN_PATH", home.join("bin/no-herdr"))
        // State of its own for each command: runs side by side do not share
        // the remembered searches of the repository list.
        .env("XDG_STATE_HOME", own_state(home))
        // The folders made here are inside this repository's target/: git
        // is not to find it above them.
        .env("GIT_CEILING_DIRECTORIES", home)
        .env("GIT_AUTHOR_NAME", "Test Author")
        .env("GIT_AUTHOR_EMAIL", "author@example.com")
        .env("GIT_AUTHOR_DATE", "2026-01-01T12:00:00Z")
        .env("GIT_COMMITTER_NAME", "Test Author")
        .env("GIT_COMMITTER_EMAIL", "author@example.com")
        .env("GIT_COMMITTER_DATE", "2026-01-01T12:00:00Z");
    c
}

/// A fresh state folder under `home`, one per command.
fn own_state(home: &Path) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    home.join("state")
        .join(N.fetch_add(1, Ordering::Relaxed).to_string())
}

pub fn git(dir: &Path, args: &[&str]) {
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

pub fn write(dir: &Path, path: &str, text: impl AsRef<[u8]>) {
    let p = dir.join(path);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

/// The catalog: long enough to scroll, with changes at the start, in the
/// middle and at the end.
pub fn catalog(edit: bool) -> String {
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

pub const CART: &str = "\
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

pub const CART_ON_BRANCH: &str = "\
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

pub const CART_EDITED: &str = "\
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
pub fn shop() -> &'static Path {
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

/// A repository with the long catalog alone, changed at the start, in the
/// middle and at the end: for scrolling.
pub fn long_repo() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = root().join("catalog");
        fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        write(&dir, "catalog.ts", catalog(false));
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-q", "-m", "Catalog"]);
        write(&dir, "catalog.ts", catalog(true));
        dir
    })
}

/// A folder holding two repositories, `alpha` (clean) and `beta` (one
/// change), and no repository itself.
pub fn projects() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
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
    })
}
