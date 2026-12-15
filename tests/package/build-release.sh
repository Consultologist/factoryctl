#!/bin/sh
# Builds an earlier release's package from its tag, for the upgrade rows:
# build-release.sh <tag> <out-dir>, for example build-release.sh v0.2.0 target/package-0.2.0
# It runs the tag's own scripts/build-deb.sh in a temporary git worktree (under $TMPDIR),
# with the build's target folder kept in target/<tag> so a second run is quick, copies the
# .deb to <out-dir> and removes the worktree. Set CARGO_NET_OFFLINE=true to build only from
# the crates already in cargo's cache (run.sh does). Needs the tag and cargo-deb 3.8.0.
# A cargo-deb build is not byte-identical to the released one; for v0.1.0 its SHA-256 is
# printed beside the released one, for information only.
set -eu
[ $# -eq 2 ] || { echo "usage: $0 <tag> <out-dir>" >&2; exit 2; }
tag=$1
case $tag in v[0-9]*) ;; *) echo "build-release.sh: '$tag' is not a version tag" >&2; exit 2 ;; esac
ver=${tag#v}
repo=$(cd "$(dirname "$0")/../.." && pwd)
mkdir -p "$2"
out=$(cd "$2" && pwd)
git -C "$repo" rev-parse --verify --quiet "$tag^{commit}" >/dev/null \
    || { echo "build-release.sh: the $tag tag is missing" >&2; exit 1; }
wt=$(mktemp -d "${TMPDIR:-/tmp}/factoryctl-$ver.XXXXXX")
cleanup() { git -C "$repo" worktree remove --force "$wt" 2>/dev/null || rm -rf "$wt"; }
trap cleanup EXIT
trap 'exit 1' INT TERM
git -C "$repo" worktree add --quiet --detach "$wt" "$tag"
CARGO_TARGET_DIR="$repo/target/$tag" "$wt/scripts/build-deb.sh"
deb=$(ls "$wt"/target/debian/factoryctl_"$ver"-*.deb)
rm -f "$out"/factoryctl_"$ver"-*.deb
cp "$deb" "$out/"
echo "built: $out/$(basename "$deb")"
if [ "$tag" = v0.1.0 ]; then
    # The released line, from the v0.1.0 release's SHA256SUMS (an immutable release).
    echo "this build: $(sha256sum "$deb" | cut -d' ' -f1)  $(basename "$deb")"
    echo "released:   f2f41fdc7f8d779f52ebff53ff83177c2ddf92ada523744d3d9bfdafb71cf99a  factoryctl_0.1.0-1_amd64.deb"
    echo "(for information only: the rows test this build)"
fi
