---
name: land
description: >-
  Land a requested Fretline change on origin/main. Invoke only when the user
  explicitly requests landing, not for review, preparation, passing checks,
  or installation of this skill.
disable-model-invocation: true
metadata:
  delta-action: land
---

# Land Fretline

An explicit landing request, including `/land`, authorizes this workflow for
the requested change. Proceed without asking for merge permission again.

1. **Confirm the destination and base.** Work only in the `fretline` repository.
   Verify that `origin` fetches from and pushes to `rodrigomd94/fretline` on
   GitHub, and that its default branch is still `main`. Record the expected
   base (`git rev-parse origin/main`) before fetching. Compare it with the
   current remote `refs/heads/main`; stop on an unexpected difference.
   Check the current contribution policy, branch protections and applicable
   rules. If review, a PR, or a queue is required, stop and explain rather
   than bypassing it. Do not change repository settings.
2. **Prepare only the requested change.** Inspect existing commits above the
   base, staged and unstaged diffs, and untracked files. For the first game
   commit, include the intended source, Cargo manifest and lockfile, README,
   profiler and `.gitignore`; include this approved project skill if it is
   part of the requested landing. Exclude `target/`, song libraries, private
   controller/config files and unrelated edits. Stage reviewed paths explicitly,
   inspect the staged diff, and commit with a descriptive message. Preserve
   unrelated work, including anything already staged. Stop on ambiguous scope
   or any conflict; do not resolve it, reset the checkout, or rewrite history.
   Record the candidate SHA and verify it descends from the expected base.
3. **Verify the exact candidate.** Use a clean checkout of the candidate SHA
   if the working directory has other changes. Run the following at the crate
   root; these are standard Cargo checks on the binary defined by `Cargo.toml`
   and `src/main.rs`, with unit tests in `src/` (including `src/game.rs`) and
   dependencies pinned by `Cargo.lock`:

   ```sh
   cargo fmt --check
   cargo test --locked --offline
   cargo clippy --locked --offline --all-targets -- -D warnings
   cargo build --release --locked --offline
   ```

   If the locked dependencies are not cached, use `cargo fetch --locked`
   as documented in `README.md`, then rerun the checks without updating the
   lockfile. Verify that **all** required local and remote checks passed for
   this candidate. If a check fails, is pending, missing, or cannot be
   verified, do not land. Reverify if the candidate changes.
4. **Publish and confirm.** Recheck `origin/main` against the recorded base.
   If unchanged, push the verified SHA with an ordinary fast-forward push:
   `git push origin "$candidate:refs/heads/main"` (`candidate` is the full
   verified SHA). Never force a push. Confirm with
   `git ls-remote origin refs/heads/main` that the destination is the candidate
   SHA. If it advanced again, fetch and check whether it contains the candidate
   before reporting the outcome. Report the verified destination and commit;
   a local commit alone is not a landing. On a blocker, say what remains
   unlanded; on an unverifiable push outcome, say so rather than guessing.
