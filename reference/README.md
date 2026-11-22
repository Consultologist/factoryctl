# reference

Material `factoryctl` is built from. **Read-only:** these are frozen copies, kept so the behaviour
`factoryctl` must preserve (or deliberately change) can be read without the other repositories.
Never edit them to "fix" something; the fix belongs in `factoryctl`'s design or code.

## `m39/`: the tooling factoryctl replaces

Copied on 2026-11-21 from:
- `Consultologist/Consultologist-Blazor` at `3b0e707a9eb41890a5b8002a14414c4d92a08cd9` (`main`);
- `Consultologist/vps-setup` at `0f3ebaa` (`main`).

| File | From | What it is |
|---|---|---|
| `run-areas.sh` | Blazor `scripts/m39-build/` | **the driver:** one Claude Code session per area, the tamper check, and the merge gate. The thing `factoryctl run` replaces |
| `guard-protected-paths.sh` | Blazor `scripts/m39-build/` | **the guard:** the Claude Code `PreToolUse` hook (exit 2 refuses). `factoryctl guard` replaces it |
| `vps-claude-settings.json` | Blazor `scripts/m39-build/` | the settings the sessions run with: only the guard hook |
| `BUILD-RUNBOOK.md` | Blazor `docs/customizable-workflow/package-format-v31/` | **the runbook** the sessions follow: the contract between a build and its sessions (design [03](../docs/03-build-model.md#the-runbooks-contract)) |
| `run-e2e.sh` | Blazor `.github/scripts/` | the browser-suite script the runbook's step 6 and CI share (quiet by default, `-v`) |
| `m39.conf` | vps-setup `config/` | the per-build config the helpers read; the ancestor of `factoryctl`'s TOML config |

## `vps-setup/`: the general scripts from the server setup

Copied on 2026-11-21 from `Consultologist/vps-setup` at `0f3ebaa` (`main`), where they live in
`scripts/`. Unlike `m39/`, these are not tied to one build.

**They are the generalised form of the M39-specific tooling, and the first attempt to supersede it.**
The M39 versions had every name built in (the repository, the branch, the labels, the log and stop
paths, the build user's alias). These take them as settings instead: a per-build config file for the
helpers (`~/.config/factory-builds/<build>.conf`), required environment variables for the scripts
(`BUILD_HOST`, `AGENT`, `MAIN_REPO`, …), and placeholders in their documentation. They were written
while running M39, so the next build would not need its scripts copied and edited. `factoryctl` is the
second, complete attempt: the same generalisation, as one tested, installable tool.

| File | What it is | What it becomes in factoryctl |
|---|---|---|
| `build-helpers.bash` | `build-run`, `build-stop`, `build-watch`, `build-list`: shell functions over a per-build config (`~/.config/factory-builds/<build>.conf`, the `{area}` log pattern `BUILD_LOG_GLOB`), skipped inside Claude Code (`CLAUDECODE`) | `factoryctl run`, `stop`, `watch`, `list` ([04](../docs/04-commands.md)) |
| `check-server.sh` | every server check, read-only, PASS / FAIL / WARN: `--admin` (sudo, password state, lingering, sshd, PAM, herdr's cgroup, time, firewall) and as the build user (deploy key, `gh`, signing without a prompt, Claude Code's login, no `ANTHROPIC_API_KEY`, tools, the Playwright browser, build configs, disk) | **the starting point for `factoryctl doctor`** ([04](../docs/04-commands.md#factoryctl-doctor-build)) |
| `clone-consultologist-repos.sh` | per-repository deploy-key SSH aliases, GitHub's host keys from its API, `url.<alias>.insteadOf` rules so submodules use the right key, the "successfully authenticated" check, clone or update | the deploy-key and clone part of `factoryctl setup` (instructions) and `doctor` (the key check) |
| `copy-playwright-browsers.sh` | downloads Playwright's browsers on the laptop with the server's own Playwright copy, and copies them to the build user (the server's region is refused by Playwright's CDN) | what `doctor` points to when the browser is missing |

## Known quirks of these copies (do not reproduce)

- **`run-areas.sh` line 11** says the stop file stops "after the current area". It actually stops
  **before the next session** (the check is at the top of each area's loop). The design fixes this with
  `factoryctl stop session|area` ([04](../docs/04-commands.md#factoryctl-stop-mode-build)).
- **The session counter is per run:** restarting the driver gives an area another 8 sessions.
  Open in the design ([TODO](../TODO/2026-11-20-build-weak-spots.md)).
- **The driver copies itself before running** (bash reads scripts as it runs). Not needed in a
  compiled, root-owned binary ([09](../docs/09-m39-handover.md)).
- **The protected-path list exists three times** (driver's `PROTECTED`, driver's `GUARDED`, the guard's
  regex), kept in step by hand. The design makes it one list ([05](../docs/05-configuration.md)).
- **`vps-setup/build-helpers.bash`**'s `build-stop` message in this copy is the corrected one ("when the running
  session ends"); the copy installed on the server may still say "once the current area is finished".

## Other notes here

- [`claude-code-notes.md`](claude-code-notes.md): facts about Claude Code that `factoryctl` depends on.
- [`github-notes.md`](github-notes.md): GitHub API facts and traps.
- [`m39-run-lessons.md`](m39-run-lessons.md): what running M39 taught, with dates and numbers.
- [`systemd-notes.md`](systemd-notes.md): systemd and ACL facts the session service depends on.
