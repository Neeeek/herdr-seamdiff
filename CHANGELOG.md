# Changelog

Notable changes to SeamDiff. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- `--snapshot <file>.cells` writes the frame as text followed by a map of
  the background colors. Snapshot tests of the whole screen use it.
- `--keys` takes pointer events too: `click:X,Y`, `press:X,Y`, `drag:X,Y`,
  `release:X,Y` and `wheel-down:X,Y` (`-up`, `-left`, `-right`, with
  `shift-` before them). A snapshot draws the screen before each of them, as
  the terminal does, so clicks land where the frame put things.

### Changed

- `--files` names the two files with `~` for the home folder, like the rest
  of SeamDiff.

### Fixed

- In Claude Code, the review could fail to start when an earlier one with
  the same process id had been killed outright: the folder of its socket
  was still there. It is now removed first.
- With `fetch` on in config.env, a `--branch` review opened in herdr with a
  `--` among its arguments took `--fetch` for a revision. It now goes
  first, as it already did in Claude Code.
- Arguments that do not go together are refused before anything opens:
  more than two revisions, two of `--staged`, `--branch` and `--files`, or
  revisions with one of them. `--staged --branch` used to review the staged
  changes and drop `--branch` without a word.

## [0.6.0] - 2026-12-17

### Added

- SeamDiff inside Claude Code, without herdr: `/plugin install seamdiff
  --marketplace Neeeek/seamdiff`, then `/seamdiff`. The review takes
  the whole window; closed and called again, it opens where you left it. The
  README lists what differs from the review in herdr.
- `f` moves between the tree and the diff as `Tab` does, and `d` and `u`
  scroll half a page without Ctrl.

### Changed

- The repository is now `Neeeek/seamdiff` (it was `Neeeek/herdr-seamdiff`).
  GitHub redirects the old address.

## [0.5.0] - 2026-12-17

### Added

- Keys work with a Cyrillic keyboard layout on (Russian, Ukrainian,
  Belarusian): a letter counts as the one on the same key of a US keyboard,
  so `т` is `n` and `х` `ъ` are `[` `]`. This goes for the repository list
  too. `,` opens the help as `?` does, being on the same key in the Russian
  PC layout.
- `b` or `Backspace` goes back from a review to the repository list it was
  opened from, with that repository still chosen, so that reviewing the next
  one takes no closing and reopening.

### Changed

- A new or deleted file, shown alone, is no longer plain on the editor's
  background: its lines have a light green tint when it is new and a light
  red one when it is deleted. Its header starts with a `NEW FILE` or
  `DELETED FILE` label in the tree's color (red for deleted), which reads
  `NEW FILE (untracked)` for a file git does not know yet, then the path,
  and ends with the only version the file is in (`only in Working tree`),
  which is why it is shown alone.

## [0.4.1] - 2026-12-15

### Changed

- A new or deleted file is shown alone across the whole width, as plain code,
  instead of beside an empty editor with every line in the color of a change.
  Its header says what it is: new, deleted, or new and not added to git yet
  (untracked, the orange ones in the tree).

## [0.4.0] - 2026-12-15

### Added

- A review called from a folder outside any git repository opens on a list of
  the repositories around to choose from (herdr opened a level above them,
  say), instead of failing: those the workspace's panes and agents work in,
  then those of `repos=` in `config.env` in that folder, or else those found
  up to `scan_depth` folders below it (2 by default). The search is
  remembered for each folder; `r` searches again. The pane becomes the review
  of the repository chosen, or takes you to its review when one is open.

### Changed

- Without a repository to choose from, `open-pane` says how to name one
  (`-C`, `--agent`, `repos=`) instead of listing commands.

## [0.3.0] - 2026-12-15

### Added

- `open-pane -C <dir>` and `open-pane --agent <name>`: review the repository
  at a path, or the one a herdr agent works in, from wherever the review is
  called; the tab label and the reuse of an open review follow that
  repository.
- `open-pane` runs from scripts, terminals in herdr panes and key bindings,
  with any arguments, outside the plugin's actions (`open-pane -h`).
- `--fetch` (and `fetch=true` in `config.env`): a branch review fetches the
  default branch from origin first, in the background; offline it stays on
  the local base and says so in the toolbar. `F` fetches again.
- The base of a branch review shows in the toolbar and the editor header as
  `base 3f2c1a9 (origin/main)`, with the ref's tip when it has moved on:
  `base 3f2c1a9 (origin/main @ a01e18e)`.

### Changed

- `--branch` prefers `origin/main` and `origin/master` to a local `main` or
  `master`, which is often behind (origin's HEAD still comes first).
- A review called from a pane outside any git repository opens nothing and
  lists the repositories of the workspace's panes, with the command that
  opens each.
- Arguments reach the review pane whole: a path with a space stays one.

### Fixed

- On a narrow toolbar, what is compared no longer overwrites the difference
  count; the help hint, then the right-hand side, give way first.

## [0.2.0] - 2026-12-15

### Added

- `placement=dock`: in a tab split in two, such as a lead agent beside a grid
  of other agents, the review covers the second half and leaves the first on
  screen. The covered panes keep running in a tab of their own and come back
  in the same arrangement when the review closes, however it closes. A tab
  that is not split gets a review tab as before.
- `seamdiff.restore` action: puts back panes that a docked review moved aside,
  for a review that was killed before it could.

### Changed

- Releases publish the crate to crates.io too, through Trusted Publishing.

## [0.1.1] - 2026-12-15

### Added

- Release builds for Linux (static, musl) and macOS, x86_64 and arm64, with
  SHA-256 checksums and build provenance attestations.

### Changed

- `herdr plugin install` and `herdr plugin update` download the release
  build for the system and verify its checksum, so installing needs neither
  Rust nor a C compiler. Elsewhere they still build from source.
- Published on crates.io: `cargo install seamdiff`.
- The README no longer compares SeamDiff with other products.

## [0.1.0] - 2026-12-15

First public release.

### Added

- Side-by-side diff of git changes: a tree of changed files and two editors
  joined by curved bands, with no filler lines on either side.
- Synchronized scrolling led by the editor you scroll, word-level highlighting
  inside modified blocks, syntax highlighting, and an ignore-whitespace mode.
- Comparisons of HEAD with the working tree (untracked files included), HEAD
  with the index, the branch with its merge base, any two revisions, or two
  files outside git.
- herdr plugin: actions for the working tree, the index and the branch. The
  review opens in a tab of its own (`Diff | <project>`) after the current one
  and is selected; calling it again reloads the open review; `q` returns to
  the tab it was called from. Placement and tab position are configurable.
- Protections for reviewing untrusted repositories: no terminal escape
  sequences from file contents or names, visible markers for invisible Unicode
  characters, size limits, no `core.fsmonitor`, and a check that a reused pane
  still runs the viewer.

[Unreleased]: https://github.com/Neeeek/seamdiff/compare/v0.6.0...HEAD
[0.6.0]: https://github.com/Neeeek/seamdiff/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/Neeeek/seamdiff/compare/v0.4.1...v0.5.0
[0.4.1]: https://github.com/Neeeek/seamdiff/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/Neeeek/seamdiff/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/Neeeek/seamdiff/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/Neeeek/seamdiff/compare/v0.1.1...v0.2.0
[0.1.1]: https://github.com/Neeeek/seamdiff/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/Neeeek/seamdiff/releases/tag/v0.1.0
