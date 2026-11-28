#!/bin/sh
# Local run of the package test: builds the .deb, then installs it in fresh ubuntu:26.04
# containers and checks it row by row (see README.md). Needs docker and cargo-deb 3.8.0.
# Where docker has no credential helper: DOCKER_CONFIG=$(mktemp -d) tests/package/run.sh
set -eu
cd "$(dirname "$0")/../.."
rm -f target/debian/factoryctl_*.deb
scripts/build-deb.sh
deb=$(ls target/debian/factoryctl_*.deb)
rc=0
docker run --rm -v "$PWD":/work -w /work ubuntu:26.04 bash tests/package/check.sh "$deb" main || rc=1
# The rm-failure row needs a mount point inside /var/lib/factoryctl (rmdir fails with EBUSY).
docker run --rm -v "$PWD":/work -w /work --mount type=tmpfs,destination=/var/lib/factoryctl/x \
    ubuntu:26.04 bash tests/package/check.sh "$deb" rmfail || rc=1
exit "$rc"
