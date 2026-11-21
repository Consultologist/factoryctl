# Build weak spots (2026-11-20)

Gaps in the unattended build setup, found while running the M39 build of Consultologist-Blazor.
Each item says where it is fixed for good. When the `factoryctl` and `vps-setup` repositories exist on
GitHub, each open item becomes an issue there and this file is deleted.

## Fixed on 2026-11-20 (for the record)

| Weak spot | Fix |
|---|---|
| The UI was only tested in CI, after a PR was open | The runbook's step 6 runs the browser suite (Consultologist-Blazor #1518) |
| The test server's request log (thousands of lines) would flood each session's context | `.github/scripts/run-e2e.sh`, quiet by default, `-v` for everything (#1519) |
| The E2E sequence was written twice (CI and runbook) and could drift | One protected script that both call (#1519) |
| Two engine bugs left area 01 with no output at 30 for `example-macros` and `example-macros-warnings` | #1514 and #1516, released v2026.11.6 and v2026.11.7, verified live; captures regenerated in #1517 |
| Areas 06 and 10 would have blocked on open questions | Empty input list (#1503, #1507) and `!x` on text (#1507, #1515) recorded |
| Playwright's CDN refuses the VPS's location (403) | Copy procedure and script, now in [`vps-setup`](https://github.com/Consultologist/vps-setup) (`docs/06-toolchain.md`, `scripts/copy-playwright-browsers.sh`) |

## Now, during M39

- [ ] **Notifications for unattended runs.** Every stop, block and merge is silent unless someone
      watches the driver's pane. Restart once with an ntfy topic, so they reach the phone:
      `build-stop m39` (wait for the stop), `build-stop m39 --clear`, `NTFY_TOPIC=<topic> build-run m39`.
      The stop waits for the running session to end (it stops after the current session), which
      can take hours. Or add `export NTFY_TOPIC=…` to `~/.config/factory-builds/m39.conf` now: it
      takes effect at the driver's next start (`build-run` reads the file), with no stop needed.
      Pick a topic nobody can guess: anyone who knows it can read the messages.
- [ ] **A Playwright update needs a manual copy.** `Microsoft.Playwright` floats at `1.*`; a new
      release wants a new Chromium build, which the VPS cannot download. A session then records a
      block at step 6 naming `Executable doesn't exist … chromium_headless_shell-NNNN`. Fix: run
      `scripts/copy-playwright-browsers.sh` (in `vps-setup`) from the laptop. (Decided: copy every time, no pin.)
- [ ] **A VPS reboot stops the build.** herdr and linger come back by themselves; the driver does
      not. After any reboot (an OVH maintenance, an upgrade that needs one): `build-run m39`.
      Automatic reboots are off for this reason.
- [ ] **`build-stop` stops after the current session, not the current area.** It can leave an area
      half done (it did: area 03, 16:04 UTC). To pause at an area boundary, watch for an
      `Area NN built` line and run `build-stop m39` right after it.
- [ ] **Usage limits.** The driver waits `M39_WAIT_MINUTES` (60) after a failed session and gives
      up after 8 sessions on one area (exit 4). A weekly limit will exhaust that; check `/usage`
      before a long unattended stretch.
- [ ] **The driver's header comment is wrong.** `run-areas.sh` line 11 says the stop file stops
      "after the current area"; it stops before the next session. One-line fix, a protected path:
      a PR to `main` on the owner's word, while the driver is stopped.

## For the factoryctl tool

Design: [`../docs/`](../docs/README.md). Several of these are already open questions there.

- [ ] **`factoryctl stop session|area|clear|status <build>`, no default mode**, and a later `abort`
      ([04](../docs/04-commands.md#factoryctl-stop-mode-build), open question 16).
- [ ] **Restart after a reboot:** run the driver as a systemd user service under linger
      (open question 12). M39 showed a reboot is the one thing that silently ends a build.
- [ ] **Notifications on by default,** with `init` asking for the topic and `doctor` sending a
      test message.
- [ ] **`doctor` checks Playwright's browser** for the version the repository's tests resolve,
      and points at the copy procedure when it is missing.
- [ ] **`doctor` warns about usage:** whatever Claude Code exposes about remaining plan usage
      (nothing machine-readable yet; see the CLI docs on `/usage`).
- [ ] **The session counter:** M39's driver counts sessions per run, so a restart resets the limit
      of 8. Decide whether `max_sessions` counts per run or per area across runs.
- [ ] **An area branch made before its integration branch moved** keeps its old starting point
      (area 03 on 2026-11-20). Harmless while there is no conflict; `status` could show how far
      behind each in-progress area branch is.

## For the `vps-setup` repository

**Done 2026-11-21:** all of this is now written up in the private repository [`vps-setup`](https://github.com/Consultologist/vps-setup) (its own to-do list is in its `docs/08-maintenance.md`). Kept here for the record:

- [x] Accounts: the admin user (sudo with a password) and the build user (no sudo, no password,
      linger); removing cloud-init's `NOPASSWD` rule; disabling cloud-init.
- [x] SSH: key + password + TOTP (`libpam-oath`) for the admin user; the build user reachable only
      from localhost, with a root-owned key file; the laptop's `ProxyJump` and `ControlMaster`
      config; `factory-up` / `factory-status` aliases (with `command ssh`, for Warp).
- [x] herdr: the server under linger, laptop clients through the jump.
- [x] GitHub: per-repository deploy keys and host aliases, URL rewriting for submodules, the
      fine-grained token, signing.
- [x] Claude Code: subscription login, no `ANTHROPIC_API_KEY`, model and plugins, folder trust.
- [x] The browser suite: system libraries (69 packages on Ubuntu 26.04), PowerShell 7.6.10 as a
      build-user .NET tool (`PATH` in `~/.profile`, never a new `~/.bash_profile`), the Chromium copy.
- [x] The `build-*` helpers and `~/.config/factory-builds/<build>.conf` (until factoryctl replaces them).

The reference for most of this is [`../docs/07-build-server.md`](../docs/07-build-server.md).
