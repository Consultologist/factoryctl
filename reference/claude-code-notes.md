# Claude Code: facts factoryctl depends on

Gathered while building and running the M39 tooling (November 2026, Claude Code 2.1.3xx). Claude Code
changes; **re-check against the official docs** (code.claude.com/docs, support.claude.com) before
relying on a detail, and record the version it was checked against. `factoryctl version` is meant to
record the version it was tested with ([10](../docs/10-open-questions.md), question 15).

## How sessions are started

```
cd <checkout> && claude -p "<prompt>" --dangerously-skip-permissions \
  --setting-sources user --settings <the build's settings file> \
  --output-format stream-json --verbose
```
- **`-p`** runs one prompt non-interactively and exits.
- **`--dangerously-skip-permissions`**: no permission prompts (unattended). This is why the guard and
  the gate exist.
- **`--setting-sources user`**: only the user's own settings are read; **project and local settings
  (`.claude/` in the repository) are not**, so a session that writes `.claude/settings.json` cannot
  switch the guard off. Found by a security review of the M39 tooling.
- **`--settings <file>`** adds the build's settings (the hook) on top.
- **`--output-format stream-json --verbose`**: one JSON object per line; `factoryctl watch` reads it.

## The hook (`PreToolUse`)

- Configured in settings as `{"hooks":{"PreToolUse":[{"matcher":"Edit|Write|MultiEdit|NotebookEdit|Bash","hooks":[{"type":"command","command":"<path>"}]}]}}`.
- The hook reads the event as JSON on **stdin**: `tool_name`, and `tool_input` (`file_path`,
  `notebook_path`, `command`, …).
- **Exit 0 allows; exit 2 refuses**, and what the hook writes to **stderr** is shown to the model as
  the reason, so it can choose another way.
- The hook runs as a separate process for **every** tool call: it must be fast, and an upgrade of the
  binary takes effect at the next call ([08](../docs/08-distribution.md#upgrading-during-a-build)).
- It must **never fail open**: if it cannot parse the event or load its config, refuse.

## The stream-json log (what `watch` parses)

- One JSON object per line. Assistant turns: `{"type":"assistant","message":{"content":[…]}}`, where
  each content item is `{"type":"text","text":…}` or `{"type":"tool_use","name":…,"input":{…}}`.
- The log file also captures **stderr**, so some lines are not JSON: skip them (the M39 `jq` pipe died
  on one at line 3537).
- The M39 `build-watch` prints the text, and one line per tool call:
  `→ <name>: <input.command // input.file_path // input.description>`.

## Environment

- **`CLAUDECODE=1`** is set inside Claude Code's Bash tool. The M39 `.bashrc` helpers skip themselves
  when it is set, so a session (which runs as the same user) never gets `build-run`/`build-stop`.
  Claude Code snapshots the user's shell functions into its Bash tool, which is why this matters.
- **`ANTHROPIC_API_KEY`**, if present, **always takes precedence in `-p` mode** and moves billing from
  the subscription to the API. `doctor` must check it is absent.

## Subscription and limits

- `claude -p` draws from **the same plan limits** as interactive use (five-hour session limit,
  weekly limit). A support article on the Agent SDK says so; a separate pool for `-p` was announced
  for 2026-06-15 and then paused.
- **A session that hits a limit ends.** Interactive mode can wait for the reset; `-p` cannot. The
  docs do not state the exit code; the M39 driver treats any non-zero exit as "probably a limit" and
  waits `wait_minutes` (60) before the next session.
- There is **no documented machine-readable way** to read remaining usage. `/usage` in an interactive
  session shows an estimate from local history only.
- `claude auth status` prints JSON: `loggedIn`, `authMethod` (`"claude.ai"` for the subscription),
  `subscriptionType` (`"max"`), and (from 2.1.318) when the login expires.

## Sessions and issue comments

A session reads the area issue's comments **only when it starts** (the runbook's step 1). Rulings
posted while a session runs reach the **next** session. On M39 this made two rulings miss area 05
and four miss area 07's plan ([m39-run-lessons](m39-run-lessons.md#rulings-and-timing)).
