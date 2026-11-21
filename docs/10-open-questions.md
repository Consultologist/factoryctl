# 10 Open questions

Everything still to decide, most important first, each with a proposal.

| # | Question | Proposal |
|---|---|---|
| 1 | **The name.** | **Decided (2026-11-21): `factoryctl`** for the repository (`Consultologist/factoryctl`), the command, the `.deb` package and the crate. Checked in throwaway containers: free as a Debian (sid) and Ubuntu 26.04 package name and as a `/usr/bin` command; free on crates.io (plain `factory` is taken there). |
| 2 | **Hosting the apt repository.** | GitHub Pages at `apt.consultologist.ai`, signed with a dedicated key ([08](08-distribution.md)). |
| 3 | **Config format and location.** | TOML, in `/etc/factoryctl/builds/`, root-owned ([05](05-configuration.md)). |
| 4 | **Does `init` also write a runbook skeleton?** The runbook must use the build's exact names (branches, titles, labels) and steps the gate relies on ([03](03-build-model.md#the-runbooks-contract)). | Yes: `factoryctl init` offers to write a skeleton with the names filled in and the steps the gate needs, for the owner to complete with the build's areas and rules. The M39 runbook is the model. |
| 5 | **How factoryctl calls GitHub.** | `gh api` as a child process for the first version ([02](02-approaches.md#calling-github)). |
| 6 | **When M39 moves over.** | Finish M39 on bash; factoryctl starts with the next build ([09](09-m39-handover.md)). |
| 7 | **Target architectures.** | `x86_64` Linux only, until an ARM server is used. |
| 8 | **Versioning.** | Semantic versioning, `v0.y.z` until the config format settles. |
| 9 | **`factoryctl status`.** | Add it: the owner checks the same things on GitHub every morning ([04](04-commands.md#factoryctl-status-build-proposed)). |
| 10 | **A configurable list of forbidden CLIs in the guard** (M39 refused `az` only). | A `[guard] forbid_commands` list, default `["az"]`. |
| 11 | **Running several builds on one server at once.** Each build has its own logs, stop file and worktrees, but sessions share the subscription's usage limits. | Allowed, with `list` showing which drivers run; the owner decides. |
| 12 | **Does factoryctl start the driver as a service** (systemd user unit) instead of in a terminal? It would restart after a reboot. | Not in the first version: a terminal under a multiplexer is what M39 proved. Revisit if reboots happen. |
| 13 | **Licence.** | MIT or Apache-2.0, the Rust ecosystem's usual choice. |
| 14 | **Which checks `doctor` makes fatal and which are warnings.** | Fatal: anything `run` would refuse. Warnings: server hardening (sudo, linger) and expiry dates. |
| 15 | **Claude Code version drift.** The hook's event format and the `-p` flags belong to Claude Code and can change. | `factoryctl version` records the tested version; `doctor` warns when the installed one is newer; the guard refuses events it cannot parse. |
| 16 | **When `stop` takes effect.** M39's driver stops before the next session, which can leave an area half done; its owner expected it to finish the area. | Two modes and no default: `factoryctl stop session <build>` and `factoryctl stop area <build>`, plus `clear` and `status`; a later `abort` noted ([04](04-commands.md#factoryctl-stop-mode-build)). |
