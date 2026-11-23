# The guard's hook entry in the managed settings

How `factoryctl guard` is installed in Claude Code, written down exactly for `init` (plan 4) to write
into the **managed settings** (root-owned, so a session cannot change it). The reasoning is in
[06-safety.md](06-safety.md), layers 4 and 5.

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
[06, layer 5](06-safety.md#5-the-sessions-read-only-trusted-settings)): `disableClaudeAiConnectors`,
`allowManagedMcpServersOnly` with `allowedMcpServers`, `autoMemoryEnabled: false`,
`syncClaudeAiPlugins: false`, `enabledPlugins`, `permissions.deny` and `env.DISABLE_AUTOUPDATER`. Their
values are left to plan 4.
