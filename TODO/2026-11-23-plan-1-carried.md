# Carried from plan 1 (2026-11-23)

What plan 1 (the foundation and the guard) leaves for later plans. Each item says where it lands.
When the `factoryctl` repository is on GitHub, each item becomes an issue there and this file is
deleted.

## For the plan that writes the managed settings and `doctor` (plan 4)

- [ ] **The hook entry:** `timeout` well above the guard's 5-second deadline (30), and
      `onFailure: "block"`; Claude Code 2.1.295 or later ([guard-hook.md](../docs/guard-hook.md)).
- [ ] **`allowedMcpServers` names only servers in the guard's `MCP_READ_SERVERS`** (`github`), and
      `doctor` checks it ([07](../docs/07-build-server.md#claude-code), [04](../docs/04-commands.md)).
- [ ] **`safe.bareRepository=explicit` in `/etc/gitconfig`**, root-owned, and a `doctor` check for
      it ([07](../docs/07-build-server.md#claude-code), [04](../docs/04-commands.md)).

## For the owner's review

- [ ] The guard's refusals beyond the table, the six readings of an edit path, and the accepted
      limits are written in [06, layer 4](../docs/06-safety.md#what-the-guard-refuses-beyond-the-table)
      as **Proposed**: confirm or change them.
