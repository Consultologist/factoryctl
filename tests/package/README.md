# Package test

Installs the built `.deb` in a fresh `ubuntu:26.04` container and checks it row by row.

- `run.sh` builds the `.deb` (`scripts/build-deb.sh`) and the 0.1.0, 0.2.0, 0.2.1, 0.2.2, 0.3.0 and 0.4.0
  packages (`build-release.sh`, offline, from cargo's cache), and runs `check.sh` in eight containers.
  Where docker has no credential helper, run it as `DOCKER_CONFIG=$(mktemp -d) tests/package/run.sh`.
- `check.sh <deb> main|rmfail` runs inside the container as root. Each row prints `PASS <name>`
  or `FAIL <name>: <why>`; the exit status is 1 if any row failed. `rmfail` needs a tmpfs mounted
  at `/var/lib/factoryctl/x` (so that `rm -r` fails there) and runs one row.
- `check.sh <deb> upgrade <0.1.0-deb>` installs 0.1.0, then checks that the new `preinst` refuses
  the upgrade while a factoryctl driver or session runs, and lets it through when none does.
  Its last row, `upgrade_from_0_1_0`, upgrades a fresh 0.1.0 holding a build config, a
  credentials file, a baseline, a group member and a server-wide
  `/etc/claude-code/managed-settings.json`: the version must be 0.5.0, all of these unchanged
  (contents, owners, modes) and `/etc/factoryctl/claude-code` there, `root:root 0755`.
- `check.sh <deb> upgrade-0.2.0 <0.2.0-deb>` installs 0.2.0 and checks the preinst refuses the
  upgrade while a driver runs (`refuses_upgrade_while_driver_runs`); `upgrade_from_0_2_0` upgrades
  a 0.2.0 server holding a format-2 build config, a credentials folder, a baseline and a build's
  managed settings: the version must be 0.5.0 and all of these unchanged (contents, owners, modes).
- `check.sh <deb> upgrade-0.2.1 <0.2.1-deb>` installs 0.2.1 and checks the same refusal;
  `upgrade_from_0_2_1` upgrades a 0.2.1 server holding a format-2 build config, a credentials
  folder, a format-3 baseline and a build's managed settings: the version must be 0.5.0 and all
  of these unchanged (contents, owners, modes). No new baseline format, so no accept config.
- `check.sh <deb> upgrade-0.2.2 <0.2.2-deb>` installs 0.2.2 and checks the same refusal;
  `upgrade_from_0_2_2` upgrades a 0.2.2 server holding the accounts, a format-2 build config
  (`m39-format-2.toml`: 0.2.2's `tests/fixtures/m39.toml`, its credentials in the order 0.3.0
  works them out), a credentials folder, a format-3 baseline, and the managed settings and session
  units 0.2.2's own `init settings` and `init units` wrote: the version must be 0.5.0 and all of
  these unchanged (contents, owners, modes). Then `doctor_names_the_conversion` (doctor refuses
  the format-2 config, naming the changes and docs/05's "Converting a format 2 config"); the
  config is replaced by its format-3 form (`tests/fixtures/m39.toml`), and
  `doctor_names_init_tool` (doctor names `sudo factoryctl init tool` for the tool config and the
  journal's settings); `units_rendered_again` and `settings_rendered_again` (since 0.4.0 the
  unit binds the build's own Claude Code and the managed hook names the build, so `init units` and
  `init settings`, without a terminal, refuse the changed files, showing the new bind line and the
  hook `/usr/bin/factoryctl guard m39`; the socket unit is unchanged).
- `check.sh <deb> upgrade-0.3.0 <0.3.0-deb>` (0.4.0 plan 3) installs 0.3.0 and checks the same
  refusal; `upgrade_from_0_3_0` upgrades a 0.3.0 server holding the accounts, its format-3 build
  config (`tests/fixtures/m39.toml` without `claude_version`, which is v0.3.0's fixture), a
  credentials folder, a format-3 baseline, and the managed settings and session units 0.3.0's own
  `init` wrote: the version must be 0.5.0 and all of these unchanged (contents, owners, modes).
  Then `server_lock_after_upgrade` (the postinst made
  `/run/factoryctl-drivers` `1770` and `server.lock` `0660`, `root:factoryctl-drivers`);
  `claude_version_named` (`setup m39` refuses the config, naming `[sessions] claude_version` and
  docs/08's "Upgrading from 0.3.0 to 0.4.0", never "missing field"); `guard_refuses_without_claude_version`
  (`factoryctl guard m39` exits 2, naming it). With the key added, `doctor_needs_init_settings_and_units`
  (`✗ managed settings` naming `init settings m39`, and `✗ units` naming `init units m39`: 0.3.0's
  hook names no build and its unit binds no Claude Code); `init_shows_the_new_hook_and_bind`
  (without a terminal each refuses its changed file, showing the hook naming the build and the
  bind line); `doctor_after_init` (the old files removed, `init` writes them, and `doctor` shows
  `✓ managed settings` and `✓ units`).
- `check.sh <deb> upgrade-0.4.0 <0.4.0-deb>` (0.5.0) installs 0.4.0 and checks the same refusal;
  `upgrade_from_0_4_0` upgrades a 0.4.0 server holding the accounts, its build config
  (`tests/fixtures/m39.toml`, which is v0.4.0's fixture), a credentials folder, a format-3
  baseline, a template, and the managed settings and session units 0.4.0's own `init` wrote: the
  version must be 0.5.0 and all of these unchanged (contents, owners, modes). Then
  `acl_curl_after_upgrade` (the two new dependencies are installed; the row removes them before
  the upgrade where nothing else needs them) and `units_and_settings_unchanged` (0.5.0's
  `init settings` and `init units`, without a terminal, find every file unchanged).
- `build-release.sh <tag> <out-dir>` builds an earlier release's package from its tag (`v0.1.0`,
  `v0.2.0`, `v0.2.1`, `v0.2.2`, `v0.3.0`, `v0.4.0`) in a temporary git worktree and removes it. A cargo-deb build is not byte-identical
  to the released one; the rows test this build (for `v0.1.0` its SHA-256 is printed beside the
  released one, for information).
- CI's `package` job runs the same eight containers on every pull request.

The container image excludes man pages and docs from packages; `check.sh` lifts that exclusion
first. "Fresh" states inside one container are made by purging and deleting what is left.
