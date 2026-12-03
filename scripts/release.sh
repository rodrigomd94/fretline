#!/bin/sh
# Build only the current remote main commit, never uncommitted files.
set -eu
mode=${1:---check}
case "$mode" in --check|--publish) ;; *) echo 'Usage: sh scripts/release.sh [--check|--publish]' >&2; exit 2;; esac
[ "$#" -le 1 ] || exit 2
cd "$(git rev-parse --show-toplevel)"
checkout=$PWD
commit=$(git rev-parse HEAD)
remote=$(git ls-remote --exit-code origin refs/heads/main)
[ "${remote%%[[:space:]]*}" = "$commit" ] || { echo 'HEAD must match origin/main. Commit and push the release changes first.' >&2; exit 1; }
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/src"
git archive -o "$tmp/source.tar" "$commit"
tar -xf "$tmp/source.tar" -C "$tmp/src"
cd "$tmp/src"
version=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml","rb"))["package"]["version"])')
tag=v$version
target=$(rustc -vV | sed -n 's/^host: //p')
case "$target" in *-linux-*) ;; *) echo 'Build this Linux release on Linux.' >&2; exit 1;; esac
export CARGO_TARGET_DIR="$tmp/target"
cargo test --locked --target "$target"
cargo build --release --locked --target "$target"
binary=$CARGO_TARGET_DIR/$target/release/fretline
[ "$("$binary" --version)" = "fretline $version" ]
asset="fretline-$tag-$target.tar.gz"
tar -czf "$tmp/$asset" -C "$(dirname "$binary")" fretline
cd "$tmp"
sha256sum "$asset" > SHA256SUMS
sha256sum --check SHA256SUMS
printf 'Verified %s (%s) at %s\n' "$tag" "$target" "$commit"
[ "$mode" = --publish ] || exit 0

# Resolve the publication destination from the invoking checkout's origin.
cd "$checkout"
repo=$(gh repo view "$(git remote get-url origin)" --json nameWithOwner --jq .nameWithOwner)
existing=$(git ls-remote origin "refs/tags/$tag")
if [ -n "$existing" ]; then
    echo "Tag $tag already exists. Refusing to replace it." >&2
    exit 1
fi
git push origin "$commit:refs/tags/$tag"
gh release create "$tag" "$tmp/$asset" "$tmp/SHA256SUMS" \
    --repo "$repo" --verify-tag --title "Fretline $tag" --generate-notes
