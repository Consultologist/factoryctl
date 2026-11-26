# The guard's hook entry in the managed settings

How `factoryctl guard` is installed in Claude Code, written down exactly for `init settings` (plan
4b) to write into the **managed settings** (root-owned, so a session cannot change it). The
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
            "command": "/usr/bin/factoryctl guard",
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
- `command: "/usr/bin/factoryctl guard"`: the absolute path, so a changed `PATH` cannot make the hook
  "not found" ([06, layer 4, "never fails open"](06-safety.md#4-the-guard-factoryctl-guard-a-claude-code-hook)).
- `timeout: 30`: seconds. It must stay **well above the guard's own 5-second deadline**, so the guard
  refuses by itself and Claude Code's timeout never decides (a timed-out hook lets the call through
  unless `onFailure` is set) ([06, layer 4](06-safety.md#4-the-guard-factoryctl-guard-a-claude-code-hook)).
- `onFailure: "block"`: a hook that fails to start, exits with a code other than 0 or 2, prints
  invalid JSON or times out then blocks the call. **Requires Claude Code 2.1.295 or later**;
  `doctor` checks the version and this field ([06, layer 4](06-safety.md#4-the-guard-factoryctl-guard-a-claude-code-hook)).
- `allowManagedHooksOnly: true` (**Proposed**): only managed hooks and the hooks of plugins the
  managed settings force-enable (`enabledPlugins`) run, so a session cannot add or replace a hook in
  user or project settings. The runbook's plugins (M39: superpowers) are force-enabled, so their
  hooks run beside the guard ([06, layer 5](06-safety.md#5-the-sessions-read-only-trusted-settings)).

## Requirements for whoever writes the managed settings

1. Keep `timeout` (30) well above the guard's 5-second deadline.
2. Claude Code must be 2.1.295 or later, or `onFailure` is not understood.

## Other managed keys

The full managed settings carry more than the entry above (listed in
[06, layer 5](06-safety.md#5-the-sessions-read-only-trusted-settings)). **Decided (the owner,
2026-11-25, plan 4b build):** `factoryctl init settings` writes, and `doctor`'s `managed settings`
row requires:

| Key | Value |
|---|---|
| `allowManagedHooksOnly` | `true` |
| `autoMemoryEnabled` | `false` |
| `syncClaudeAiPlugins` | `false` |
| `disableClaudeAiConnectors` | `true` |
| `allowManagedMcpServersOnly` | `true` |
| `allowedMcpServers` | a list; entries the guard does not read from are removed, `[]` when absent (allows none) |
| `env.DISABLE_AUTOUPDATER` | `"1"` |
| `disableAllHooks` | absent, or `false` |
| `enabledPlugins` | every plugin in the union of the installed builds' `[guard] plugins` is `true`; no other key, except one whose value is `false` (the owner's block, which holds at every scope) |

`permissions.deny` is not written by `init settings` and not checked by `doctor`.

## Merging into an existing file

**Decided (the owner, 2026-11-26).** `init settings` merges: it keeps every key it does not own,
sets the ones above, shows the diff and asks (the confirm rule of
[04](04-commands.md#factoryctl-init-config-askfile-units-credentials-settings)).
- The guard's entry is put first. In any other `PreToolUse` entry with matcher `"*"`, only the hook
  that runs `/usr/bin/factoryctl guard` is dropped: the entry is removed when that leaves it no
  hook, and kept with its other hooks otherwise. Entries with other matchers are kept.
- `enabledPlugins`: every entry whose value is `false` is kept (a `false` blocks a plugin at every
  scope), unless its key is in the union, which is set `true`; the union's plugins are set `true`;
  every other entry is removed.
- A file that is not a JSON object, or whose `hooks`, `hooks.PreToolUse` or `env` has the wrong
  type, is refused, and the entries to add are printed.
- The file is written with `serde_json`'s pretty form, so its **keys come out sorted**. A
  hand-written file's first diff can therefore reorder keys and reformat numbers (`1e3` becomes
  `1000.0`), and duplicate keys collapse to one. The values are kept.
- **To verify:** whether Claude Code rejects a whole managed-settings file over one malformed hook
  entry. `init settings` keeps a hook entry it does not own as it is, so one malformed entry would
  stay.
