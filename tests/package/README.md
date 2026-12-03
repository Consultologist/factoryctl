# Package test

Installs the built `.deb` in a fresh `ubuntu:26.04` container and checks it row by row.

- `run.sh` builds the `.deb` (`scripts/build-deb.sh`) and the 0.1.0 package (`build-0.1.0.sh`,
  offline, from cargo's cache), and runs `check.sh` in three containers.
  Where docker has no credential helper, run it as `DOCKER_CONFIG=$(mktemp -d) tests/package/run.sh`.
- `check.sh <deb> main|rmfail` runs inside the container as root. Each row prints `PASS <name>`
  or `FAIL <name>: <why>`; the exit status is 1 if any row failed. `rmfail` needs a tmpfs mounted
  at `/var/lib/factoryctl/x` (so that `rm -r` fails there) and runs one row.
- `check.sh <deb> upgrade <0.1.0-deb>` installs 0.1.0, then checks that the new `preinst` refuses
  the upgrade while a factoryctl driver or session runs, and lets it through when none does.
  Its last row, `upgrade_from_0_1_0`, upgrades a fresh 0.1.0 holding a build config, a
  credentials file, a baseline, a group member and a server-wide
  `/etc/claude-code/managed-settings.json`: the version must be 0.2.0, all of these unchanged
  (contents, owners, modes) and `/etc/factoryctl/claude-code` there, `root:root 0755`.
- `build-0.1.0.sh <out-dir>` builds the 0.1.0 package from the `v0.1.0` tag in a temporary git
  worktree and removes it. A cargo-deb build is not byte-identical to the released one; the rows
  test this build, and its SHA-256 is printed beside the released one for information.
- CI's `package` job runs the same three containers on every pull request.

The container image excludes man pages and docs from packages; `check.sh` lifts that exclusion
first. "Fresh" states inside one container are made by purging and deleting what is left.
