# Publishing a release

Use a Linux machine with Git, Rust, Python 3.11+, and the GitHub CLI signed
in with release access to the repository. The binary targets the machine's
native Rust host triple. A build made on x86-64 is not a Raspberry Pi binary.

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
