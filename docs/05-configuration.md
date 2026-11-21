# 05 Configuration

**Decided:** every build-specific value lives in a per-build config file; the structure below was
agreed. **Proposed:** the format (TOML), the location, the exact keys and defaults.

## Where the files live

| File | Owner and mode | Holds |
|---|---|---|
| `/etc/factoryctl/builds/<build>.toml` | root, `0644` | the build's config |
| `/etc/factoryctl/builds/<build>.claude-settings.json` | root, `0644` | the Claude Code settings for the build's sessions: the `PreToolUse` hook running `factoryctl guard --build <build>` |
| `<state>/<build>/logs/` | build user | session logs, merge errors |
| `<state>/<build>/stop` | build user | the stop file |

`<state>` defaults to `~/.local/state/factoryctl` for the build user.

**Why root-owned:** the config names the protected paths and the rules the gate applies. If the
build user could edit it, so could an agent session, and the protection would be advisory (an
anti-goal in [01](01-intent.md)). `factoryctl init` writes these files with `sudo`. The build user
needs only to read them. The stop file and logs stay writable by the build user: the worst an
agent can do with them is stop the build, which fails safe.

(In M39 the equivalent values were hard-coded in protected files of the app repository, and a tamper
check compared them with `main`. Root ownership replaces that for factoryctl's own config.)

## Format

**Proposed: TOML.** Readable, comments allowed, the Rust ecosystem's usual config format (`serde` +
`toml`). Unknown keys are refused, so a misspelt key never silently falls back to a default.

## Settings

`{build}` and `{area}` are filled in wherever a pattern allows them.

### `[build]`

| Key | Meaning | Default | M39 |
|---|---|---|---|
| `title` | a human name, used in notifications | the build name | `"Milestone 39: specVersion 31"` |
| `repository` | `owner/name` on GitHub | (required) | `"Consultologist/Consultologist-Blazor"` |
| `checkout` | the main checkout on the server | (required) | `"~/Projects/Consultologist-Blazor"` |
| `worktrees` | where area worktrees go (the runbook tells sessions; `doctor` and `status` read it) | `"~/Projects/worktrees"` | same |
| `base_branch` | the branch the integration branch starts from, and which the owner merges into | `"main"` | `"main"` |
| `integration_branch` | where areas merge | `"{build}-build"` | `"m39-build"` |
| `runbook` | path in the repository | (required) | `"docs/customizable-workflow/package-format-v31/BUILD-RUNBOOK.md"` |

### `[areas]`

| Key | Meaning | Default | M39 |
|---|---|---|---|
| `ids` | the areas, in order | (required) | `["00", "01", …, "13"]` |
| `branch` | an area's branch | `"{build}-area-{area}"` | `"m39-area-{area}"` |
| `issue_title_prefix` | an area issue's title starts with this | (required) | `"M39 build, area {area}:"` |

### `[labels]`

| Key | Default | M39 |
|---|---|---|
| `area` | `"{build}-area"` | `"m39-area"` |
| `parent` | `"{build}-build-parent"` | `"m39-build-parent"` |
| `built` | `"{build}-built"` | `"m39-built"` |
| `needs_decision` | `"needs-decision"` | `"needs-decision"` |

### `[gate]`

| Key | Meaning | Default | M39 |
|---|---|---|---|
| `required_checks` | check runs that must exist and pass on the PR's head | (required) | `["test"]` |
| `accepted_conclusions` | conclusions that count as passing | `["success", "skipped", "neutral"]` | same |
| `merge_method` | `merge`, `squash` or `rebase` | `"merge"` | `"merge"` |
| `check_minutes` | how long to wait for checks to finish | `120` | `120` |

### `[protected]`

| Key | Meaning | Default | M39 |
|---|---|---|---|
| `paths` | path patterns no session may change and no PR may touch (see the pattern rules below) | the fixed set below | the fixed set plus the runbook |
| `extra` | added to the fixed set | `[]` | `[]` |

**The fixed set** (always protected, whatever the config says): `.github/`, `.claude/` at any depth,
`AGENTS.md`, `CLAUDE.md` and `CLAUDE.local.md` at any depth, and the build's runbook. These are the
CI, the agent's settings and the agent's instructions; a build that needs to change one is done by
the owner, not a session. M39 also protected `scripts/m39-build/`, the driver; factoryctl's own code
is outside the repository, so it no longer needs to be listed.

**Pattern rules (proposed):** a pattern ending in `/` matches a directory and everything under it; a
leading `**/` matches at any depth; otherwise a pattern is a path from the repository root. The
same patterns serve the guard, the gate and the tamper check, so the three can never disagree (in
M39 they were three hand-kept copies of one list).

### `[sessions]`

| Key | Meaning | Default | M39 |
|---|---|---|---|
| `max_sessions` | sessions per area before giving up (exit 4) | `8` | `8` |
| `wait_minutes` | pause after a failed session | `60` | `60` (30 was the script's default; 60 was used) |
| `claude_args` | extra arguments for `claude -p` (for example a model) | `[]` | `[]` |

### `[content_repositories]` (optional)

Repositories the build also changes, each with its checkout. Sessions push their own integration
branch there directly (M39: `m39-build` in three contract repositories). factoryctl does not gate
them; `doctor` checks their keys and checkouts.

| Key | M39 |
|---|---|
| `"Consultologist/consultologist-package-format"` | `"~/Projects/consultologist-package-format"` |
| `"Consultologist/consultologist-agents"` | `"~/Projects/consultologist-agents"` |
| `"Consultologist/consultologist-provenance"` | `"~/Projects/consultologist-provenance"` |

### `[notify]`

| Key | Meaning | Default |
|---|---|---|
| `ntfy_topic` | if set, notifications also go to `https://ntfy.sh/<topic>` | unset |
| `ntfy_server` | for a self-hosted ntfy | `"https://ntfy.sh"` |

The topic is a shared secret: anyone who knows it can read the notifications. The file is readable
by the build user, which is acceptable; notifications carry no secrets.

### `[paths]`

| Key | Default |
|---|---|
| `state` | `"~/.local/state/factoryctl"` |

## The M39 build as a config

```toml
# /etc/factoryctl/builds/m39.toml
[build]
title = "Milestone 39: specVersion 31"
repository = "Consultologist/Consultologist-Blazor"
checkout = "~/Projects/Consultologist-Blazor"
runbook = "docs/customizable-workflow/package-format-v31/BUILD-RUNBOOK.md"

[areas]
ids = ["00", "01", "02", "03", "04", "05", "06", "07", "08", "09", "10", "11", "12", "13"]
issue_title_prefix = "M39 build, area {area}:"

[gate]
required_checks = ["test"]

[sessions]
wait_minutes = 60

[content_repositories]
"Consultologist/consultologist-package-format" = "~/Projects/consultologist-package-format"
"Consultologist/consultologist-agents" = "~/Projects/consultologist-agents"
"Consultologist/consultologist-provenance" = "~/Projects/consultologist-provenance"
```

Everything else takes its default.

## Validation (proposed)

- Required keys present, unknown keys refused.
- Area ids unique; `--from` must name one of them.
- Every pattern that should hold `{area}` does.
- The integration branch is not the base branch.
- `required_checks` is not empty: a gate that requires no check would merge on an empty list.
- Paths beginning `~/` resolve against the build user's home, not root's.
