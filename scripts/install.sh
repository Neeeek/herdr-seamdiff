#!/bin/sh
# Puts the seamdiff binary in place; `herdr plugin install` and
# `herdr plugin update` run this, and so does the first /seamdiff in Claude
# Code after an install or an update.
#
# It downloads the release build for this machine and for the version in
# Cargo.toml, and installs it only if it matches the release's SHA256SUMS.
# With no build for this machine (or no network), it builds from source
# instead, if cargo is installed.
#
#   SEAMDIFF_BUILD_FROM_SOURCE=1   skip the download, always build
#   SEAMDIFF_RELEASE_BASE=<url>    download from elsewhere (for testing)

set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

repo="Neeeek/herdr-seamdiff"
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
base="${SEAMDIFF_RELEASE_BASE:-https://github.com/$repo/releases/download}"
# Only https, unless a test points the download somewhere else.
protocols="=https"
[ -n "${SEAMDIFF_RELEASE_BASE:-}" ] && protocols="=https,http,file"

say() { printf 'seamdiff: %s\n' "$*" >&2; }

# The Rust target of the release build that runs here.
target() {
    case "$(uname -m)" in
    x86_64 | amd64) arch=x86_64 ;;
    aarch64 | arm64) arch=aarch64 ;;
    *) return 1 ;;
    esac
    case "$(uname -s)" in
    Linux) echo "$arch-unknown-linux-musl" ;;
    Darwin) echo "$arch-apple-darwin" ;;
    *) return 1 ;;
    esac
}

fetch() { # url file
    if command -v curl >/dev/null 2>&1; then
        curl --proto "$protocols" --tlsv1.2 -fsSL --retry 3 -o "$2" "$1"
    elif command -v wget >/dev/null 2>&1; then
        wget -q -O "$2" "$1"
    else
        say "neither curl nor wget is installed"
        return 1
    fi
}

sha256() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d ' ' -f 1
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | cut -d ' ' -f 1
    else
        return 1
    fi
}

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

download() {
    if ! t=$(target); then
        say "no release build for $(uname -s) $(uname -m)"
        return 1
    fi
    name="seamdiff-v$version-$t"
    url="$base/v$version"
    say "downloading $name"
    fetch "$url/$name.tar.gz" "$tmp/$name.tar.gz" || {
        say "could not download $url/$name.tar.gz"
        return 1
    }
    fetch "$url/SHA256SUMS" "$tmp/SHA256SUMS" || {
        say "could not download $url/SHA256SUMS"
        return 1
    }
    want=$(awk -v f="$name.tar.gz" '$2 == f || $2 == "*" f { print $1 }' "$tmp/SHA256SUMS")
    got=$(sha256 "$tmp/$name.tar.gz") || {
        say "no sha256sum or shasum to check the download with"
        return 1
    }
    if [ -z "$want" ] || [ "$want" != "$got" ]; then
        say "CHECKSUM MISMATCH for $name.tar.gz: not installing it"
        return 1
    fi
    # set -e does not reach into a function tested by `if`: check each step.
    tar -xzf "$tmp/$name.tar.gz" -C "$tmp" || return 1
    mkdir -p dist || return 1
    cp "$tmp/$name/seamdiff" dist/seamdiff.new || return 1
    chmod 755 dist/seamdiff.new || return 1
    if ! dist/seamdiff.new --version >/dev/null 2>&1; then
        rm -f dist/seamdiff.new
        say "the downloaded binary does not run here"
        return 1
    fi
    mv -f dist/seamdiff.new dist/seamdiff
    say "installed $(dist/seamdiff --version)"
}

build() {
    cargo=$(command -v cargo || true)
    [ -z "$cargo" ] && [ -x "$HOME/.cargo/bin/cargo" ] && cargo="$HOME/.cargo/bin/cargo"
    if [ -z "$cargo" ]; then
        say "cannot build from source either: cargo is not installed."
        say "Install Rust (https://rustup.rs) and a C compiler, then try again (in herdr: herdr plugin update seamdiff)"
        return 1
    fi
    say "building from source with $cargo"
    "$cargo" build --release --locked
    say "built $(target/release/seamdiff --version)"
}

if [ -n "${SEAMDIFF_BUILD_FROM_SOURCE:-}" ]; then
    build
elif ! download; then
    say "falling back to a build from source"
    build
fi
