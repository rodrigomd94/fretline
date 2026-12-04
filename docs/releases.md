# Publishing a release

## Automated GitHub Actions release (recommended)

Pushing a version tag `v<version>` triggers `.github/workflows/release.yml`,
which runs all checks and builds archives for **Linux (`x86_64`, `aarch64`/Raspberry Pi)**
and **macOS (`aarch64` Apple Silicon, `x86_64` Intel)**, plus `fretline-server`
binaries for each platform and a combined `SHA256SUMS` file:

1. Set the package version in `Cargo.toml` and update `Cargo.lock`
   (`cargo check --offline`). Commit and push to `main`.
2. Create and push the matching tag:

   ```sh
   git tag v0.3.0
   git push origin v0.3.0
   ```

The workflow verifies that the tag matches `Cargo.toml`, runs formatting,
Clippy, Rust tests, and Go server tests on both architectures, and creates the
GitHub Release automatically.

## Local manual release

If you want to build and publish a native binary locally instead of using CI,
use a Linux machine with Git, Rust, Python 3.11+, and the GitHub CLI signed in
with release access. The binary targets the machine's native Rust host triple.

1. Set the package version in `Cargo.toml` and update `Cargo.lock`. Commit
   and push everything that belongs in this release to `main`.
2. Run `sh scripts/release.sh --check` for a dry run. It builds from the
   committed snapshot, runs the tests, checks the binary's version, and
   verifies the archive checksum. Uncommitted files are not packaged.
3. Run `sh scripts/release.sh --publish`. It repeats the checks, tags the
   verified commit as `v<version>`, and creates a GitHub Release with a
   native Linux binary archive, `SHA256SUMS`, and generated notes.

The command won't move an existing tag. If publishing is interrupted after
the tag is pushed, inspect the tag and release on GitHub before retrying.
