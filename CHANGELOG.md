# Changelog

Notable changes to SeamDiff. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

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

[Unreleased]: https://github.com/Neeeek/herdr-seamdiff/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/Neeeek/herdr-seamdiff/releases/tag/v0.1.0
