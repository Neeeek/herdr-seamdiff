# SeamDiff

[![CI](https://github.com/Neeeek/seamdiff/actions/workflows/ci.yml/badge.svg)](https://github.com/Neeeek/seamdiff/actions/workflows/ci.yml)
[![Security audit](https://github.com/Neeeek/seamdiff/actions/workflows/audit.yml/badge.svg)](https://github.com/Neeeek/seamdiff/actions/workflows/audit.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A side-by-side diff viewer for the terminal, made for reviewing what your
agents changed: a tree of changed files and two editors, joined by curved bands
that show which lines became which. Neither side gets filler lines: each editor
shows its file as it is, and the two scroll together. It runs in
[herdr](#in-herdr), inside [Claude Code](#in-claude-code) and in
[any terminal](#in-any-terminal).

![SeamDiff: a file tree on the left, the old and the new version of a file side by side, with curved bands between changed blocks](docs/screenshot.svg)

## Contents

- [Features](#features)
- [Install](#install)
  - [Building from source](#building-from-source)
- [In herdr](#in-herdr)
  - [Choosing a repository](#choosing-a-repository)
  - [Branch reviews](#branch-reviews)
  - [Another repository, from scripts and keys](#another-repository-from-scripts-and-keys)
  - [Beside a lead agent](#beside-a-lead-agent)
- [In Claude Code](#in-claude-code)
- [In any terminal](#in-any-terminal)
- [Keys](#keys)
- [Safety](#safety)
- [Development](#development)
- [License](#license)

## Features

- Line blocks come from a histogram diff (imara-diff, the algorithm git uses).
  Changed words inside a modified block get a brighter background.
- Syntax highlighting comes from syntect with bat's syntaxes, in a dark scheme.
- Scrolling stays in step: the editor you scroll leads, and the other one keeps
  the matching line a third of the way down the screen.
- A new or deleted file has nothing to compare with: it takes the whole width,
  as plain code on a light green (new) or red (deleted) background. Its header
  puts a `NEW FILE` or `DELETED FILE` label before its path, or an orange
  `NEW FILE (untracked)` when git does not know the file yet, and names the
  only version it is in.
- The tree colors files by their state: blue modified, green new, orange new
  but untracked, gray and struck through deleted.
- Bands are drawn with eighth-block characters, so their curves move in 1/8 of a
  row.
- In herdr and Claude Code, a folder that holds several repositories opens on a
  [list of them](#choosing-a-repository), and a review goes back to it.
- [Keys](#keys) work with a Cyrillic keyboard layout on too.
- Built to open repositories you do not trust (see [Safety](#safety)).

## Install

| Where | Install | Open |
| --- | --- | --- |
| [herdr](#in-herdr) | `herdr plugin install Neeeek/seamdiff` | a key you bind |
| [Claude Code](#in-claude-code) | `/plugin install seamdiff --marketplace Neeeek/seamdiff` | `/seamdiff` |
| [any terminal](#in-any-terminal) | `cargo install seamdiff`, or a [release](https://github.com/Neeeek/seamdiff/releases) | `seamdiff` |

It runs on Linux and macOS, x86_64 or arm64. herdr and Claude Code download the
release build for your system and check it against the release's SHA-256
checksums; they need no Rust.

### Building from source

Where there is no release build (another platform, or no network), herdr and
Claude Code build from source instead. That needs Rust 1.88 or newer
([rustup](https://rustup.rs)) and a C compiler for the bundled Oniguruma regex
library: `build-essential` on Debian and Ubuntu, the Xcode Command Line Tools
on macOS. To run a local checkout:

```sh
cargo build --release
herdr plugin link "$PWD"   # in herdr
claude --plugin-dir "$PWD" # in Claude Code, for one session
```

## In herdr

Install it from the [herdr plugin marketplace](https://herdr.dev/plugins/) or
with the command above; it needs herdr 0.9 or newer. `herdr plugin update
seamdiff` brings a new version.

Bind the action to a key in `~/.config/herdr/config.toml`:

```toml
[[keys.command]]
key = "f9"
type = "plugin_action"
command = "seamdiff.open"
description = "review changes"
```

If herdr is running, `herdr server reload-config` makes it read the key.

Actions:

| Action                 | Compares                                       |
| ---------------------- | ---------------------------------------------- |
| `seamdiff.open`        | HEAD ↔ working tree, untracked files too       |
| `seamdiff.open-staged` | HEAD ↔ index                                   |
| `seamdiff.open-branch` | merge base with origin/main ↔ working tree     |

The viewer reviews the repository of the focused pane (to review another one,
see [below](#another-repository-from-scripts-and-keys)) and opens in a tab of
its own, `Diff | <project>`, right after the tab you called it from, and
switches to it; the tab you came from (a lead agent, say) stays untouched.
`<project>` is the herdr workspace name when the repository is the workspace's
own, otherwise the repository's folder name (a worktree, another checkout).
Calling the same action again for the same repository switches to the open
review and reloads it instead of opening another tab; `q` closes the tab and
brings you back to where you were. When the focused pane is not in a git
repository (herdr opened a level above them, say), the pane opens on a list of
the repositories around to choose from; see
[below](#choosing-a-repository).

Pane placement and default arguments can be set in `config.env` in the folder
that `herdr plugin config-dir seamdiff` prints:

```sh
tab_position=next  # where the tab goes: next (default, after the current tab), first or last
placement=dock     # tab (default), dock, overlay, zoomed or split
args=-w            # e.g. always ignore whitespace
fetch=true         # branch reviews fetch origin's default branch first (below)
scan_depth=2       # how deep the repository list looks below a folder (0: not at all)
repos=~/work/shop/api:~/work/shop/web  # or name the repositories yourself
```

### Choosing a repository

In a folder that is not in a git repository but holds several, the review opens
on a list of them:

![The list of repositories in ~/work/shop: api, libs/ui and web, each with its branch](docs/repositories.svg)

| Keys                        | Action                                       |
| --------------------------- | -------------------------------------------- |
| `Enter`, a digit or a click | review that repository, in the same pane     |
| `b` `Backspace`             | in the review: back to the list              |
| `r`                         | look for repositories again                  |
| `q` `Esc`                   | close the list, or the review opened from it |

In herdr, the list starts with the repositories the workspace's panes and agents
work in, and says who works where. If a review of the one you choose is open
already, you go to that review. The status bar shows the command that opens the
chosen repository from a [script](#another-repository-from-scripts-and-keys).

The rest comes from the folder itself: the repositories up to two folders below
it. Hidden folders, `node_modules`, `target`, `vendor`, `dist` and `build` are
skipped, and repositories are not searched inside. The search is remembered, so
the list opens at once the next time.

Two settings in [`config.env`](#in-herdr) change that:

- `scan_depth` is how many folders deep to look;
- `repos` names the repositories instead: paths separated by `:`, with `~` for
  the home folder. Each folder lists only those inside it, so one setting can
  serve every project.

### Branch reviews

`--branch` compares the working tree with its merge base with the default
branch: the one origin's HEAD points to, else `origin/main` or
`origin/master`, and only then a local `main` or `master`, which is often
behind. The toolbar and the left editor show the base and where it came from,
`base 3f2c1a9 (origin/main)`, and the ref's own tip when it has moved on
since: `base 3f2c1a9 (origin/main @ a01e18e)`.

`origin/main` is only as fresh as the last fetch. With `--fetch` (or
`fetch=true`), a branch review fetches the default branch from origin when it
opens, in the background: the review shows the local base at once and moves to
the fresh one when the fetch is done. If the fetch fails (offline, no access),
the review stays on the local base, says `not fetched` in the toolbar and why
in the status bar. `F` fetches again and reloads. The fetch updates only
origin's copy of that branch (`refs/remotes/origin/main`); see
[Safety](#safety) for what else it does not do.

### Another repository, from scripts and keys

`seamdiff open-pane` is what the actions run, and you can run it yourself with
any arguments: from a terminal or a script in a herdr pane, or from a key
binding. It opens the review in the workspace it was called from, as the
actions do, and reuses an open review of the same repository and arguments.

```sh
seamdiff open-pane --branch --agent web    # the repository herdr agent "web" works in
seamdiff open-pane --branch -C ~/work/api  # the repository at a path
seamdiff open-pane --branch --fetch        # the current directory's, fetching first
seamdiff open-pane -h                      # all of it
```

`--agent` takes an agent's name as `herdr agent list` shows it (`herdr agent
rename <pane> <name>` gives one) and reviews the repository of the directory
it works in, a subfolder included. Without `-C` or `--agent`, `open-pane`
reviews the current directory in a herdr pane, and the focused pane's
directory from a key binding; outside any repository, it opens the
[list](#choosing-a-repository).

The plugin folder's `bin/seamdiff` is the command to run. Put it on your
`PATH` once, for key bindings and scripts, or use `cargo install seamdiff`
(the pane still runs the plugin's own build):

```sh
ln -s ~/projects/seamdiff/bin/seamdiff ~/.local/bin/seamdiff  # where you linked the plugin from
```

```toml
[[keys.command]]
key = "f10"
type = "shell"
command = "seamdiff open-pane --branch --fetch --agent web"
description = "branch review of web"
```

herdr runs key commands with the `PATH` it was started with; where `seamdiff`
is not on it, give the whole path (`$HOME/.local/bin/seamdiff open-pane …`).
Errors from a key binding have no terminal to show in, so try the command in a
pane first.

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

## In Claude Code

SeamDiff also opens inside a Claude Code session in the terminal, with or
without herdr. At the prompt:

```
/plugin install seamdiff --marketplace Neeeek/seamdiff
```

Then `/seamdiff` reviews the repository Claude was started in, or opens the
[list](#choosing-a-repository) when there is none:

```
/seamdiff                    HEAD ↔ working tree
/seamdiff --staged           HEAD ↔ index
/seamdiff --branch           merge base with origin/main ↔ working tree
/seamdiff ~/work/shop/api    another folder (in quotes if it has spaces)
/seamdiff -h                 all of it: --fetch and -w work here too
```

The first call after an install or an update downloads the release build and
checks it as the herdr install does. `q` or `Esc` closes the review, and the
same command opens it again where you left it, with the changes reloaded. It
keeps one review at a time, until the session ends. With herdr installed,
`args`, `fetch`, `repos` and `scan_depth` in its [`config.env`](#in-herdr)
count here too.

To update, run `claude plugin update seamdiff@seamdiff` in a shell.

It is the same viewer, drawn by Claude Code, so a few things differ from herdr:

- Claude Code keeps some keys to itself: `f` stands in for `Tab`, `d` and `u`
  for `Ctrl+D` and `Ctrl+U`, and `Esc` closes the review even when the list of
  keys is open (`?` closes only that). The wheel does not scroll sideways;
  `h` and `l` do.
- There is no bold, underline or strikethrough: the line that marks an
  insertion point has gaps where there is code, and deleted files in the tree
  are gray only.
- Emoji, CJK and other wide characters show as `?`, and so do some rare
  characters of other scripts.
- When Claude asks you something, the review gives up the whole window; a click
  on it brings it back.

The command is for the terminal only: Claude's desktop app does not have it. In
the app's own terminal pane, run `seamdiff` [by itself](#in-any-terminal).

Written for and tested with Claude Code 2.1.351, on macOS.

## In any terminal

`cargo install seamdiff` builds it (with [Rust and a C
compiler](#building-from-source)); a
[release](https://github.com/Neeeek/seamdiff/releases) has it built.

```sh
seamdiff                  # HEAD ↔ working tree
seamdiff --staged         # HEAD ↔ index
seamdiff --branch         # merge base with origin/main ↔ working tree
seamdiff --branch --fetch # the same, origin/main fetched first
seamdiff main             # main ↔ working tree
seamdiff HEAD~3 HEAD      # two revisions (also a..b, a...b)
seamdiff --files a.txt b.txt
seamdiff -w               # ignore whitespace
seamdiff -C ~/work/api    # the repository at a path
seamdiff -h               # all of it
```

## Keys

| Keys                       | Action                                  |
| -------------------------- | --------------------------------------- |
| `n` `F7` `Alt+↓`           | next difference, then the next file     |
| `N` `p` `Shift+F7` `Alt+↑` | previous difference                     |
| `]` `[` `Alt+→` `Alt+←`    | next / previous file                    |
| `j` `k` `↑` `↓`            | scroll a line                           |
| `Space` `PgDn` `PgUp`      | scroll a page                           |
| `d` `u` `Ctrl+D` `Ctrl+U`  | half a page                             |
| `g` `G` `Home` `End`       | top / bottom                            |
| `h` `l` `←` `→` `0`        | scroll sideways                         |
| `s`                        | keyboard drives the other editor        |
| `f` `Tab`                  | move between the tree and the diff      |
| `w`                        | ignore whitespace on / off (below)      |
| `t`                        | show / hide the file tree               |
| `r`                        | reload the changes                      |
| `F`                        | fetch the base from origin, reload      |
| `b` `Backspace`            | back to the repository list it came from |
| `?` `F1`                   | all keys                                |
| `q` `Esc`                  | close                                   |

In the tree, `j` and `k` choose a file, which opens at once, `h` and `l` (or
`Space`) close and open a folder, and `Enter` goes to the diff.

Letter keys also work with a Russian, Ukrainian or Belarusian layout on: the
key counts, not the letter it types, so `n` is the same key as `т`. (`,` opens
the list of keys too: it is what the `?` key types in the Russian PC layout.)

The mouse wheel scrolls the editor under the pointer (with Shift, sideways);
clicking selects files in the tree; the scrollbar on the right shows where the
changes are and can be dragged.

With whitespace ignored (`w`, or `-w` on the command line), lines that differ
only in spaces, tabs or indentation count as equal, like `git diff -w`: a
re-indented block or trailing spaces stop showing up as changes, so the real
edits in reformatted code stand out. The toolbar says when it is on.

Inside Claude Code a few keys are [different](#in-claude-code).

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
- Nothing goes over the network and nothing is written to the repository,
  except with `--fetch` (or `fetch=true`, or `F`): then git fetches the default
  branch from origin into `refs/remotes/origin/<branch>`, and nothing else
  (no tags, no submodules, no `FETCH_HEAD`). The repository's hooks do not
  run, `ext::` transports are refused, git never prompts, and it has no
  terminal, so ssh and credential helpers cannot ask for a password over the
  review; keys in an agent and stored credentials still work. The fetch gives
  up after a minute. It does use the remote and the credentials setup from the
  repository's `.git/config`, so leave `fetch=true` off if you open reviews of
  repositories you do not trust.
- Before reusing an open review, the plugin checks that the pane still runs
  the viewer it started (herdr reuses pane ids after a restart), so it never
  types into another pane.
- The binary the install downloads (in Claude Code, the first `/seamdiff`) is
  built by this repository's release workflow and installed only if it matches
  the release's `SHA256SUMS`. Each archive also carries a build provenance
  attestation, which you can check with
  `gh attestation verify <archive> -R Neeeek/seamdiff`.

## Development

```sh
cargo test
cargo run -- -C ../some-repo
# Render a frame without a terminal (.svg, .png or .txt):
cargo run -- -C ../some-repo --snapshot frame.svg --size 200x50 --keys "n n"
```

The Claude Code part is in `hooks/`: it starts `seamdiff embed`, which draws
into a pipe, shows its frames and passes keys and clicks on (the protocol is
described in `src/embed.rs`). Run it from a checkout, which uses your own
build:

```sh
cargo build --release
claude --plugin-dir .
claude plugin validate .
```

Pull requests run formatting, clippy and the tests on Linux and macOS, and
check the minimum Rust version; a merge to `main` runs them again on Linux.
Jobs that GitHub finds no runner for (macOS runners run short at times) are
rerun automatically, up to 3 times. `main` is also audited weekly against the
RustSec advisory database. Changes are listed in [CHANGELOG.md](CHANGELOG.md),
and security reports go through [SECURITY.md](SECURITY.md).

To release: set the new version in `Cargo.toml`, `herdr-plugin.toml` and
`.claude-plugin/plugin.json` (a test compares them), add its section to
`CHANGELOG.md`, and push a tag `vX.Y.Z` right after the merge: until the
release is out, new installs find nothing to download and build from source.
The release workflow builds static Linux binaries (musl) and macOS binaries for
x86_64 and arm64, attests their provenance, and attaches them with `SHA256SUMS`
to the GitHub release, which `scripts/install.sh` downloads from; then it
publishes the crate to crates.io through Trusted Publishing, with no stored
token.

## License

[MIT](LICENSE)
