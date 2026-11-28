#!/bin/sh
# Builds target/debian/factoryctl_<version>_<arch>.deb. The one place the build commands
# live: CI's package job and the release workflow both call this. Needs cargo-deb 3.8.0.
set -eu
cd "$(dirname "$0")/.."
cargo build --release --locked
cargo run --locked --example mangen -- target/man
cargo run --locked --example completions -- target/completions
cargo deb --no-build --locked -o target/debian/
