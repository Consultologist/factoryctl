#!/bin/sh
# Local run of the package test: builds the .deb, then installs it in fresh ubuntu:26.04
# containers and checks it row by row (see README.md). Needs docker and cargo-deb 3.8.0.
# Where docker has no credential helper: DOCKER_CONFIG=$(mktemp -d) tests/package/run.sh
set -eu
cd "$(dirname "$0")/../.."
rm -f target/debian/factoryctl_*.deb
scripts/build-deb.sh
deb=$(ls target/debian/factoryctl_*.deb)
# The 0.1.0, 0.2.0, 0.2.1, 0.2.2, 0.3.0 and 0.4.0 packages for the upgrade rows, built offline from cargo's cache (no download).
CARGO_NET_OFFLINE=true tests/package/build-release.sh v0.1.0 target/package-0.1.0
old=$(ls target/package-0.1.0/factoryctl_0.1.0-*.deb)
CARGO_NET_OFFLINE=true tests/package/build-release.sh v0.2.0 target/package-0.2.0
old2=$(ls target/package-0.2.0/factoryctl_0.2.0-*.deb)
CARGO_NET_OFFLINE=true tests/package/build-release.sh v0.2.1 target/package-0.2.1
old3=$(ls target/package-0.2.1/factoryctl_0.2.1-*.deb)
CARGO_NET_OFFLINE=true tests/package/build-release.sh v0.2.2 target/package-0.2.2
old4=$(ls target/package-0.2.2/factoryctl_0.2.2-*.deb)
CARGO_NET_OFFLINE=true tests/package/build-release.sh v0.3.0 target/package-0.3.0
old5=$(ls target/package-0.3.0/factoryctl_0.3.0-*.deb)
CARGO_NET_OFFLINE=true tests/package/build-release.sh v0.4.0 target/package-0.4.0
old6=$(ls target/package-0.4.0/factoryctl_0.4.0-*.deb)
rc=0
docker run --rm -v "$PWD":/work -w /work ubuntu:26.04 bash tests/package/check.sh "$deb" main || rc=1
# The rm-failure row needs a mount point inside /var/lib/factoryctl (rmdir fails with EBUSY).
docker run --rm -v "$PWD":/work -w /work --mount type=tmpfs,destination=/var/lib/factoryctl/x \
    ubuntu:26.04 bash tests/package/check.sh "$deb" rmfail || rc=1
docker run --rm -v "$PWD":/work -w /work ubuntu:26.04 bash tests/package/check.sh "$deb" upgrade "$old" || rc=1
docker run --rm -v "$PWD":/work -w /work ubuntu:26.04 bash tests/package/check.sh "$deb" upgrade-0.2.0 "$old2" || rc=1
docker run --rm -v "$PWD":/work -w /work ubuntu:26.04 bash tests/package/check.sh "$deb" upgrade-0.2.1 "$old3" || rc=1
docker run --rm -v "$PWD":/work -w /work ubuntu:26.04 bash tests/package/check.sh "$deb" upgrade-0.2.2 "$old4" || rc=1
docker run --rm -v "$PWD":/work -w /work ubuntu:26.04 bash tests/package/check.sh "$deb" upgrade-0.3.0 "$old5" || rc=1
docker run --rm -v "$PWD":/work -w /work ubuntu:26.04 bash tests/package/check.sh "$deb" upgrade-0.4.0 "$old6" || rc=1
exit "$rc"
