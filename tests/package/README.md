# Package test

Installs the built `.deb` in a fresh `ubuntu:26.04` container and checks it row by row.

- `run.sh` builds the `.deb` (`scripts/build-deb.sh`) and runs `check.sh` in two containers.
  Where docker has no credential helper, run it as `DOCKER_CONFIG=$(mktemp -d) tests/package/run.sh`.
- `check.sh <deb> main|rmfail` runs inside the container as root. Each row prints `PASS <name>`
  or `FAIL <name>: <why>`; the exit status is 1 if any row failed. `rmfail` needs a tmpfs mounted
  at `/var/lib/factoryctl/x` (so that `rm -r` fails there) and runs one row.
- CI's `package` job runs the same two containers on every pull request.

The container image excludes man pages and docs from packages; `check.sh` lifts that exclusion
first. "Fresh" states inside one container are made by purging and deleting what is left.
