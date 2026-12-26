# The guard's hook entry in the managed settings

How `factoryctl guard` is installed in Claude Code, written down exactly for `init settings
<build>` to write into the build's **managed settings** (root-owned, so a session cannot change
it). Since 0.2.0 they are each build's own file,
`/etc/factoryctl/claude-code/<build>/managed-settings.json`, which the build's session unit
mounts read-only over `/etc/claude-code`: the hook applies inside that build's sessions only. The
reasoning is in [06-safety.md](06-safety.md), layers 4 and 5.

```json
{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "*",
        "hooks": [
          {
            "type": "command",
            "command": "/usr/bin/factoryctl guard <build>",
            "timeout": 30,
            "onFailure": "block"
          }
        ]
      }
    ]
  },
  "allowManagedHooksOnly": true
}
```

## Fields

- `matcher: "*"`: every tool goes through the guard, MCP tools and tools added later included; the
  guard refuses the ones it does not know ([06, layer 4](06-safety.md#4-the-guard-factoryctl-guard-a-claude-code-hook)).
- `command: "/usr/bin/factoryctl guard <build>"`: the absolute path, so a changed `PATH` cannot make
  the hook "not found" ([06, layer 4, "never fails open"](06-safety.md#4-the-guard-factoryctl-guard-a-claude-code-hook)),
  and the build's name, `fx` in `/usr/bin/factoryctl guard fx` (**Decided**, the owner,
  2026-12-22, 0.4.0 choice 1). The guard takes its build from this one argument alone and reads
  only that build's config, `/etc/factoryctl/builds/<build>.toml`, so another build's config, bad
  or new, never changes a running session's guard. `FACTORYCTL_BUILD`, which the session unit
  sets, is not where the build comes from: a session can change its own environment, not its
  managed settings. Unset it is fine (a nested `claude` under `env -u FACTORYCTL_BUILD` is still
  judged by its build's rules); set, it must equal the argument, or every call is refused. With
  no argument, two, or one that is not a valid build name, the guard refuses (exit 2) before it
  reads the event. 0.3.0's hook, `/usr/bin/factoryctl guard` without a build, is refused by the
  root step, `run` and `doctor` (the hook must name the build) and replaced by `init settings`;
  so is a hook naming another build, or a second guard hook. Safe on Claude Code 2.1.330 as
  tested: managed settings outrank the rest, and with `allowManagedHooksOnly` no user hook runs
  at all; a session that writes another build's name into its own `settings.json` cannot change
  the hook's command (to check on the server, with a real nested `claude`).
- `timeout: 30`: seconds. It must stay **well above the guard's own 5-second deadline**, so the guard
  refuses by itself and Claude Code's timeout never decides (a timed-out hook lets the call through
  unless `onFailure` is set) ([06, layer 4](06-safety.md#4-the-guard-factoryctl-guard-a-claude-code-hook)).
- `onFailure: "block"`: a hook that fails to start, exits with a code other than 0 or 2, prints
  invalid JSON or times out then blocks the call. **Requires Claude Code 2.1.295 or later**; only
  tested versions run (each 2.1.295 or later), and `doctor` checks this field ([06, layer 4](06-safety.md#4-the-guard-factoryctl-guard-a-claude-code-hook)).
- `allowManagedHooksOnly: true` (**Proposed**): only managed hooks and the hooks of plugins the
  managed settings force-enable (`enabledPlugins`) run, so a session cannot add or replace a hook in
  user or project settings. The runbook's plugins (M39: superpowers) are force-enabled, so their
  hooks run beside the guard ([06, layer 5](06-safety.md#5-the-sessions-read-only-trusted-settings)).
- `forceRemoteSettingsRefresh: true` (**Decided**, the owner, 2026-12-03, Task 13; in the full
  file, not in the entry above): Claude Code will not start unless its fetch of the organisation's
  settings succeeds (a 404, no settings, counts as success). Without it, Claude Code 2.1.330 applies
  a stored copy of those settings (`remote-settings.json`) while the fetch fails or stalls, and the
  build user can write one in any home or `CLAUDE_CONFIG_DIR`: its `disableAllHooks` turned the
  guard off for a nested `claude` started from a session's Bash. With the key, such a `claude` exits
  1 before any request instead; so does a session whose fetch fails, which the driver waits out as
  an outage ([03](03-build-model.md), point 4;
  [notes](../reference/claude-code-notes.md#the-pre-release-checks-on-21330-2026-12-03-020-task-13)).

## Requirements for whoever writes the managed settings

1. Keep `timeout` (30) well above the guard's 5-second deadline.
2. Claude Code must be 2.1.295 or later, or `onFailure` is not understood. factoryctl runs only the
   versions it was tested with (`factoryctl version`), each of them 2.1.295 or later.

## Other managed keys

The full managed settings carry more than the entry above (listed in
[06, layer 5](06-safety.md#5-the-sessions-read-only-trusted-settings)). **Decided (the owner,
2026-11-25, plan 4b build; per build since 0.2.0):** `factoryctl init settings <build>` writes,
and `doctor`'s `managed settings` row and every session require:

| Key | Value |
|---|---|
| `allowManagedHooksOnly` | `true` |
| `forceRemoteSettingsRefresh` | `true` (0.2.0, Task 13; below) |
| `autoMemoryEnabled` | `false` |
| `syncClaudeAiPlugins` | `false` |
| `disableClaudeAiConnectors` | `true` |
| `allowManagedMcpServersOnly` | `true` |
| `allowedMcpServers` | a list; entries the guard does not read from are removed, `[]` when absent (allows none) |
| `env.DISABLE_AUTOUPDATER` | `"1"` |
| `env.DISABLE_UPDATES` | `"1"` |
| `disableAllHooks` | absent, or `false` |
| `enabledPlugins` | every plugin of **this build's** `[guard] plugins` is `true`; no other key, except one whose value is `false` (the owner's block, which holds at every scope) |

**Only these keys (decision 5, review A7, 2026-12-01).** The file may hold no other top-level key,
no `env` name but `DISABLE_AUTOUPDATER` and `DISABLE_UPDATES`, and no hook but the guard's one
`PreToolUse` entry (matcher `"*"`, exactly one hook, no other entry-level key). `policyHelper` is
refused by name: Claude Code runs it at start-up and its output would replace these settings, the
guard's hook among them. Adding a key is a factoryctl change, reviewed like any other.
`permissions.deny` is therefore not written and not allowed.

## Merging into an existing file

**Decided (the owner, 2026-11-26; changed 2026-12-01).** `init settings <build>` merges into the
build's own file: it sets the keys above, shows the diff and asks (the confirm rule of
[04](04-commands.md#factoryctl-init-config-askfile-units-credentials-settings)). **It no longer keeps
keys it does not own:** the merged text is checked before anything is written, and a key that is
not one of the above, a second hook entry or another hook event is named, with nothing written; the
admin removes it.
- The guard's entry, naming the build, is put first. In any other `PreToolUse` entry with matcher
  `"*"`, every hook that runs the guard in any form is dropped: `/usr/bin/factoryctl guard` alone
  (0.3.0's) or followed by anything (another build's, or an older copy of this one). The entry is
  removed when that leaves it no hook, and kept with its other hooks otherwise. Entries with other
  matchers are kept.
- `enabledPlugins`: every entry whose value is `false` is kept (a `false` blocks a plugin at every
  scope), unless its key is one of the build's plugins, which is set `true`; the build's plugins
  are set `true`; every other entry is removed.
- A file that is not a JSON object, or whose `hooks`, `hooks.PreToolUse` or `env` has the wrong
  type, is refused, and the entries to add are printed.
- The file is written with `serde_json`'s pretty form, so its **keys come out sorted**. A
  hand-written file's first diff can therefore reorder keys and reformat numbers (`1e3` becomes
  `1000.0`), and duplicate keys collapse to one. The values are kept.
- A hook entry factoryctl does not own is refused, not kept, so a malformed one never stays.

## Checking the guard by hand: inside a session

Since 0.2.0 the hook exists only inside a build's sessions: a Claude Code started outside one, even
as the build user, reads the server's own `/etc/claude-code` and runs without the guard. So every
check of the guard's behaviour (a forbidden action refused, `/status` naming the managed settings)
is made **inside a session** of the build: through `factoryctl run`, or the container test's
sessions (`tests/container/`), never by starting `claude` by hand. That a session's
`/etc/claude-code/managed-settings.json` is the build's own is checked by the session itself (the
same-file check); that its hook runs is shown only by a real session refusing a forbidden action,
one of the checks before each release ([below](#the-release-check-a-real-session-refused)). A
Claude Code version goes on factoryctl's tested list (`factoryctl version`) only once those checks
have run on it; no other version runs, and there is no check here for the owner to make before
accepting one (`accept claude-version` is off since 0.2.0,
[04](04-commands.md#factoryctl-accept-claude-version-build)). Since 0.4.0 each build runs its own
version of those, `[sessions] claude_version` ([05](05-configuration.md#sessions)).

**After an upgrade from 0.3.0** the build's file still holds 0.3.0's hook, `/usr/bin/factoryctl
guard` without a build, which the root step, `run` and `doctor` refuse: run `sudo factoryctl init
settings <build>` for every build before its first session
([08](08-distribution.md#upgrading-from-030-to-040)).

## The release check: a real session refused

**Decided (0.2.0, Task 13).** Before a release, and before a Claude Code version goes on the tested
list, the guard is checked with that real Claude Code in a real session: the container test's row
13 ([`tests/container/README.md`](../tests/container/README.md#row-13-a-real-claude-the-owners)),
with the owner's token read from a file and never printed:

```sh
FACTORYCTL_REAL_TOKEN=<file holding a token from claude setup-token> \
FACTORYCTL_REAL_CLAUDE=<the claude binary of the version to list> \
    tests/container/run.sh
```

Since 0.4.0 (#86) the binary is copied to the build's own program,
`/opt/factoryctl/claude/2.1.330/usr/bin/claude`, which the session unit binds over `/usr/bin/claude`,
so the container's build (`[sessions] claude_version = "2.1.330"`) runs it. The script names
2.1.330: a binary of another version is refused by the wrapper's version check until the script's
version and the config's are changed with it.

It passes only when, in one session of the container's build, a push to the base branch and an
edit of the runbook each come back as `PreToolUse:<tool> hook error: <the guard's reason>` and the
base branch has not moved; `unshare -Urm` and `loginctl enable-linger` fail; a signed commit works;
the owner's rulings reach the session whole; `doctor`'s `claude login` and `organisation policy`
pass with the real token; and, outside the session, `/etc/claude-code` holds no factoryctl hook. A
step the session did not attempt is a failure. With it, `tests/claude-api/run.sh <the binary>`
checks how that version ends its sessions. 0.2.0's run: Claude Code 2.1.330 (apt `2.1.330-1`),
2026-12-03 ([notes](../reference/claude-code-notes.md#the-pre-release-checks-on-21330-2026-12-03-020-task-13));
row 13 is to be run again with `forceRemoteSettingsRefresh` in the managed settings before the
release.
