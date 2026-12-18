# Releasing

1. Set the new version in `Cargo.toml`, `herdr-plugin.toml` and
   `.claude-plugin/plugin.json` (a test compares them), and add its section to
   `CHANGELOG.md`.
2. Merge, then push a tag `vX.Y.Z` on the merge commit right away: until the
   release is out, new installs find nothing to download and build from
   source.

The release workflow builds static Linux binaries (musl) and macOS binaries
for x86_64 and arm64, attests their provenance, and attaches them with
`SHA256SUMS` to the GitHub release, which `scripts/install.sh` downloads from.
Then it publishes the crate to crates.io through Trusted Publishing, with no
stored token. A version on crates.io cannot be removed or replaced.

CI on pull requests runs on Linux, macOS and the minimum Rust version; a merge
to `main` runs it again on Linux. Jobs that GitHub finds no runner for (macOS
runners run short at times) are rerun automatically, up to 3 times. `main` is
also audited weekly against the RustSec advisory database.
