# SeamDiff

[![CI](https://github.com/Neeeek/herdr-seamdiff/actions/workflows/ci.yml/badge.svg)](https://github.com/Neeeek/herdr-seamdiff/actions/workflows/ci.yml)
[![Security audit](https://github.com/Neeeek/herdr-seamdiff/actions/workflows/audit.yml/badge.svg)](https://github.com/Neeeek/herdr-seamdiff/actions/workflows/audit.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A side-by-side diff viewer for [herdr](https://herdr.dev), made for reviewing
what your agents changed: a tree of changed files and two editors, joined by
curved bands that show which lines became which. Neither side gets filler
lines: each editor shows its file as it is, and the two scroll together.

![SeamDiff: a file tree on the left, the old and the new version of a file side by side, with curved bands between changed blocks](docs/screenshot.svg)

- Line blocks come from a histogram diff (imara-diff, the algorithm git uses).
  Changed words inside a modified block get a brighter background.
- Syntax highlighting comes from syntect with bat's syntaxes, in a dark scheme.
- Scrolling stays in step: the editor you scroll leads, and the other one keeps
  the matching line a third of the way down the screen.
- Bands are drawn with eighth-block characters, so their curves move in 1/8 of a
  row.
- Built to open repositories you do not trust (see [Safety](#safety)).

## Install

From the [herdr plugin marketplace](https://herdr.dev/plugins/), or directly:

```sh
herdr plugin install Neeeek/herdr-seamdiff
```

That is all it takes on Linux and macOS, x86_64 or arm64, with herdr 0.9 or
newer: the install downloads the release build for your system and checks it
against the release's SHA-256 checksums. Updates work the same way:

```sh
herdr plugin update seamdiff
```

### Building from source

Where there is no release build (another platform, or no network), the
install builds from source instead. That needs Rust 1.88 or newer
([rustup](https://rustup.rs)) and a C compiler for the bundled Oniguruma regex
library: `build-essential` on Debian and Ubuntu, the Xcode Command Line Tools
on macOS. To build from source on purpose, or from a local checkout:

```sh
cargo build --release
herdr plugin link "$PWD"
```

Bind the action to a key in `~/.config/herdr/config.toml`:

```toml
[[keys.command]]
key = "f9"
type = "plugin_action"
command = "seamdiff.open"
description = "review changes"
```

Actions:

| Action                 | Compares                                   |
| ---------------------- | ------------------------------------------ |
| `seamdiff.open`        | HEAD ↔ working tree, untracked files too   |
| `seamdiff.open-staged` | HEAD ↔ index                               |
| `seamdiff.open-branch` | merge base with main/master ↔ working tree |

The viewer reviews the repository of the focused pane and opens in a tab of
its own, `Diff | <project>`, right after the tab you called it from, and
switches to it; the tab you came from (a lead agent, say) stays untouched.
`<project>` is the herdr workspace name when the repository is the workspace's
own, otherwise the repository's folder name (a worktree, another checkout).
Calling the same action again for the same repository switches to the open
review and reloads it instead of opening another tab; `q` closes the tab and
brings you back to where you were.

Pane placement and default arguments can be set in `config.env` in the folder
that `herdr plugin config-dir seamdiff` prints:

```sh
tab_position=next  # where the tab goes: next (default, after the current tab), first or last
placement=dock     # tab (default), dock, overlay, zoomed or split
args=-w            # e.g. always ignore whitespace
```

### Beside a lead agent

On a wide screen you may keep a lead agent in the left half of a tab and
the other agents in a grid on the right. With `placement=dock` the review
covers that right half (the second half of the tab's top split: the right or
bottom side) and leaves the left half on screen:

- the panes of the right half move, still running, to a tab of their own,
  `Dock`, in the same arrangement, and the review takes their place;
- `q` moves them back, in the same arrangement and proportions;
- in a tab that is not split, the review opens in a tab of its own as usual.

The panes go back however the review ends: `q`, an error, or herdr closing
its pane. Should a review be killed outright, the next review puts them back
first, and so does the `seamdiff.restore` action from the command palette.

## Without herdr

The binary works in any terminal. Install it with `cargo install seamdiff`,
or take it from a [release](https://github.com/Neeeek/herdr-seamdiff/releases):

```sh
seamdiff                  # HEAD ↔ working tree
seamdiff --staged         # HEAD ↔ index
seamdiff --branch         # merge base with main ↔ working tree
seamdiff main             # main ↔ working tree
seamdiff HEAD~3 HEAD      # two revisions (also a..b, a...b)
seamdiff --files a.txt b.txt
seamdiff -w               # ignore whitespace
```

## Keys

| Keys                       | Action                                  |
| -------------------------- | --------------------------------------- |
| `n` `F7` `Alt+↓`           | next difference, then the next file     |
| `N` `p` `Shift+F7` `Alt+↑` | previous difference                     |
| `]` `[` `Alt+→` `Alt+←`    | next / previous file                    |
| `j` `k` `↑` `↓`            | scroll a line                           |
| `Space` `PgDn` `PgUp`      | scroll a page                           |
| `Ctrl+D` `Ctrl+U`          | half a page                             |
| `g` `G`                    | top / bottom                            |
| `h` `l` `←` `→` `0`        | scroll sideways                         |
| `s`                        | keyboard drives the other editor        |
| `Tab`                      | move between the tree and the diff      |
| `w`                        | ignore whitespace on / off (below)      |
| `t`                        | show / hide the file tree               |
| `r`                        | reload the changes                      |
| `?`                        | all keys                                |
| `q` `Esc`                  | close                                   |

The mouse wheel scrolls the editor under the pointer (with Shift, sideways);
clicking selects files in the tree; the scrollbar on the right shows where the
changes are and can be dragged.

With whitespace ignored (`w`, or `-w` on the command line), lines that differ
only in spaces, tabs or indentation count as equal, like `git diff -w`: a
re-indented block or trailing spaces stop showing up as changes, so the real
edits in reformatted code stand out. The toolbar says when it is on.

## Safety

The repository under review is treated as untrusted: an agent wrote it, or it
came from somewhere else.

- File contents and file names cannot drive your terminal: control characters
  show as `·`, so escape sequences (clipboard writes, title changes, cursor
  tricks) never reach it.
- Characters that are invisible but change the code, such as bidi controls
  (Trojan Source), zero-width spaces and joiners after ASCII, or a byte order
  mark, show as amber name tags (`RLO`, `ZWSP`, …) in the code and as
  `⟨ZWSP⟩` in paths, so `admin` and `admin` with a hidden space look different.
- Files over 8 MB are not loaded (blob sizes are asked of git first), symlinks
  show the path they point to and are not followed, and only regular files are
  read from the working tree.
- The viewer runs git in the repository, so like `git status` it follows the
  repository's `.git/config`. `core.fsmonitor`, which would run a command from
  it on every look at the working tree, is turned off; clean filters still run,
  since git-lfs relies on them. A `.git/config` does not travel with
  `git clone`, but it does with an archive: do not open reviews of unpacked
  repositories you do not trust, any more than you would run `git status` there.
- Before reusing an open review, the plugin checks that the pane still runs
  the viewer it started (herdr reuses pane ids after a restart), so it never
  types into another pane.
- The binary the install downloads is built by this repository's release
  workflow and installed only if it matches the release's `SHA256SUMS`. Each
  archive also carries a build provenance attestation, which you can check
  with `gh attestation verify <archive> -R Neeeek/herdr-seamdiff`.

## Development

```sh
cargo test
cargo run -- -C ../some-repo
# Render a frame without a terminal (.svg, .png or .txt):
cargo run -- -C ../some-repo --snapshot frame.svg --size 200x50 --keys "n n"
```

Pull requests run formatting, clippy and the tests on Linux and macOS, and
check the minimum Rust version; `main` is also audited weekly against the
RustSec advisory database. Changes are listed in [CHANGELOG.md](CHANGELOG.md),
and security reports go through [SECURITY.md](SECURITY.md).

To release: set the new version in `Cargo.toml` and `herdr-plugin.toml`, add
its section to `CHANGELOG.md`, and push a tag `vX.Y.Z`. The release workflow
builds static Linux binaries (musl) and macOS binaries for x86_64 and arm64,
attests their provenance, and attaches them with `SHA256SUMS` to the GitHub
release, which `scripts/install.sh` downloads from; then it publishes the
crate to crates.io through Trusted Publishing, with no stored token.

## License

[MIT](LICENSE)
