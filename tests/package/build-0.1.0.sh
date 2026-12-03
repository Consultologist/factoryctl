#!/bin/sh
# Builds the 0.1.0 package from the v0.1.0 tag, for the upgrade rows: build-0.1.0.sh <out-dir>
# It runs the tag's own scripts/build-deb.sh in a temporary git worktree (under $TMPDIR),
# with the build's target folder kept in target/v0.1.0 so a second run is quick, copies the
# .deb to <out-dir> and removes the worktree. Set CARGO_NET_OFFLINE=true to build only from
# the crates already in cargo's cache (run.sh does). Needs the v0.1.0 tag and cargo-deb 3.8.0.
# A cargo-deb build is not byte-identical to the released one: its SHA-256 is printed beside
# the released one for information only.
set -eu
[ $# -eq 1 ] || { echo "usage: $0 <out-dir>" >&2; exit 2; }
repo=$(cd "$(dirname "$0")/../.." && pwd)
mkdir -p "$1"
out=$(cd "$1" && pwd)
git -C "$repo" rev-parse --verify --quiet 'v0.1.0^{commit}' >/dev/null \
    || { echo "build-0.1.0.sh: the v0.1.0 tag is missing" >&2; exit 1; }
wt=$(mktemp -d "${TMPDIR:-/tmp}/factoryctl-0.1.0.XXXXXX")
cleanup() { git -C "$repo" worktree remove --force "$wt" 2>/dev/null || rm -rf "$wt"; }
trap cleanup EXIT
trap 'exit 1' INT TERM
git -C "$repo" worktree add --quiet --detach "$wt" v0.1.0
CARGO_TARGET_DIR="$repo/target/v0.1.0" "$wt/scripts/build-deb.sh"
deb=$(ls "$wt"/target/debian/factoryctl_0.1.0-*.deb)
rm -f "$out"/factoryctl_0.1.0-*.deb
cp "$deb" "$out/"
echo "built: $out/$(basename "$deb")"
# The released line, from the v0.1.0 release's SHA256SUMS (an immutable release).
echo "this build: $(sha256sum "$deb" | cut -d' ' -f1)  $(basename "$deb")"
echo "released:   f2f41fdc7f8d779f52ebff53ff83177c2ddf92ada523744d3d9bfdafb71cf99a  factoryctl_0.1.0-1_amd64.deb"
echo "(for information only: the rows test this build)"
