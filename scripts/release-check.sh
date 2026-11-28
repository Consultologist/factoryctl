#!/bin/sh
# release-check.sh <tag> <cargo_toml> <main_ref>
# Refuses (exit 1, one sentence) unless the tag is v<version in Cargo.toml> and the tagged
# commit is on <main_ref>. The release workflow runs it before it builds or makes anything.
set -eu
[ "$#" -eq 3 ] || { echo "usage: release-check.sh <tag> <cargo_toml> <main_ref>" >&2; exit 2; }
tag=$1 cargo_toml=$2 main_ref=$3
case $tag in
v*) ;;
*) echo "The tag $tag must start with v and be v<version>." >&2; exit 1 ;;
esac
# Only a plain vX.Y.Z releases: cargo-deb writes a prerelease as ~rc1, which the asset names
# would not match, and packages ignores such tags.
if ! printf '%s\n' "$tag" | grep -Eq '^v[0-9]+\.[0-9]+\.[0-9]+$'; then
    echo "The tag $tag must be exactly vX.Y.Z (digits only); prereleases are not released." >&2
    exit 1
fi
version=$(sed -n '/^\[package\]/,/^\[/{s/^version *= *"\([^"]*\)".*/\1/p;}' "$cargo_toml" | head -n 1)
[ -n "$version" ] || { echo "No version found in $cargo_toml." >&2; exit 1; }
if [ "$tag" != "v$version" ]; then
    echo "The tag $tag does not match $cargo_toml, whose version is $version (expected v$version)." >&2
    exit 1
fi
# The tag is resolved strictly as a tag: a branch with the same name must not pass.
if ! commit=$(git rev-parse --verify --quiet "refs/tags/$tag^{commit}") \
    || ! git merge-base --is-ancestor "$commit" "$main_ref" 2>/dev/null; then
    echo "The tag $tag is not on main ($main_ref); a release is made only from main." >&2
    exit 1
fi
echo "The tag $tag matches $cargo_toml and is on main."
