# Contributing

Building from source needs Rust 1.88 or newer and a C compiler for the
bundled Oniguruma regex library (`build-essential` on Debian and Ubuntu, the
Xcode Command Line Tools on macOS).

```sh
cargo test
cargo run -- -C ../some-repo
# Render a frame without a terminal (.svg, .png, .txt or .cells):
cargo run -- -C ../some-repo --snapshot frame.svg --size 200x50 --keys "n n"
```

## Checks

Pull requests run these on Linux and macOS, and check the minimum Rust
version; run them before you push:

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

## Snapshot tests

`tests/snapshots.rs` builds small repositories, renders frames of them with
`--snapshot <file>.cells` (the text and a map of the background colors) and
compares them with the ones kept in `tests/snapshots/`. A change that is not
meant to alter the screen leaves them as they are.

`tests/embed.rs` plays Claude Code's part for `seamdiff embed`: it reads the
frames from stdout, sends keys, pointer events and sizes to the socket, and
compares the frames the same way. It also checks that closing hides the
review, and that `end` or a signal leaves no socket behind.

The tests share their repositories and a clean environment (no git
configuration, no herdr, fixed commit dates) in `tests/common/`.

After a change meant to alter the screen, look at the new frames with
`cargo insta review` (from `cargo install cargo-insta`), or write them all
with `INSTA_UPDATE=always cargo test`, and check the diff before committing.

## In herdr

To try a local checkout in herdr instead of the installed release:

```sh
cargo build --release
herdr plugin link "$PWD"
```

## In Claude Code

The Claude Code part is in `hooks/`: it starts `seamdiff embed`, which draws
into a pipe, shows its frames and passes keys and clicks on (the protocol is
described in `src/embed.rs`). Run it from a checkout, which uses your own
build:

```sh
cargo build --release
claude --plugin-dir .
claude plugin validate .
```

## Changes and releases

Changes are listed in [CHANGELOG.md](CHANGELOG.md), releases are made as
[RELEASING.md](RELEASING.md) says, and security reports go through
[SECURITY.md](SECURITY.md).
