# Carried from plan 1 (2026-11-23)

What plan 1 (the foundation and the guard) leaves for later plans. Each item says where it lands.
When the `factoryctl` repository is on GitHub, each item becomes an issue there and this file is
deleted.

## For the plan that writes the managed settings and `doctor` (plan 4: `doctor` 4a, `setup` 4c)

- [x] **The hook entry, `doctor`'s check:** `timeout` well above the guard's 5-second deadline,
      and `onFailure: "block"`; Claude Code 2.1.295 or later
      ([guard-hook.md](../docs/guard-hook.md)).
      Done (plan 4a): `managed settings` requires the entry's keys to be exactly `type`,
      `command`, `timeout` (at least 10) and `onFailure` `"block"`, with matcher `"*"`; `claude
      version` requires 2.1.295.
- [x] (4c) **The hook entry, written:** `setup` prints it with `timeout` 30. Done (plan 4c: step 11, The managed settings).
- [x] **`allowedMcpServers` names only servers in the guard's `MCP_READ_SERVERS`** (`github`), and
      `doctor` checks it ([07](../docs/07-build-server.md#claude-code), [04](../docs/04-commands.md)).
      Done (plan 4a): `managed settings`, with `allowManagedMcpServersOnly` true and the list
      required.
- [x] **A `doctor` check for `safe.bareRepository=explicit` in `/etc/gitconfig`**, root-owned
      ([07](../docs/07-build-server.md#claude-code), [04](../docs/04-commands.md)). Done (plan 4a):
      `git system config`.
- [x] (4c) **`safe.bareRepository=explicit` in `/etc/gitconfig`:** `setup` prints the step. Done (plan 4c: step 5, Git ignores bare repositories).

## For the owner's review

- [ ] The guard's refusals beyond the table, the six readings of an edit path, and the accepted
      limits are written in [06, layer 4](../docs/06-safety.md#what-the-guard-refuses-beyond-the-table)
      as **Proposed**: confirm or change them.
      Kept: see the 4d note (TODO/2026-11-27-plan-4d-carried.md).

## Fixed after plan 1 (follow-up pull request)

Found by the review and the security reviews of plan 1. Each fix has rows in the table tests.

- [x] **`git remote add|set-url|rename` were allowed**, though they write a remote's URL into
      `.git/config`; so were `remote.pushDefault` and `branch.<b>.pushRemote|remote|merge`. Rule 11
      refuses them now.
- [x] **Rule 11 gave one reason for everything it matched** (`grep -rn HOME src` read "git aliases
      and push settings…"). It now names the class: aliases and push settings, where a push goes, or
      another configuration, home or git directory.
- [x] **`git --work-tree` was allowed** (`GIT_WORK_TREE` was not). Rule 11 refuses it, with `=` or
      a space.
- [x] **One build's `**/` pattern did not cover another build's repository.** An edit in any
      repository is now also checked against every build's any-depth patterns.
- [x] **A home config path with an extra `/` or `./` passed** (`~//.gitconfig`,
      `$HOME/./.claude.json`). The shell rules now match `.claude`, `.claude.json` and `.gitconfig`
      by their last path components, anywhere.
- [x] **A Bash command was checked only against the build whose folder it ran in.** It is now
      checked against the rules of every build on the server, `forbid_commands` and root-anchored
      patterns included: shell text cannot tell which repository a command touches, and the
      working folder is the session's own. Builds that share a server should agree on them. An
      edit is checked against its own build's full list and every build's `**/` patterns.
- [x] **CI never started:** every run ended in `startup_failure`, because the organisation's
      Actions policy allows only GitHub-owned, verified and `Azure/*` actions, and blocked
      `dtolnay/rust-toolchain`. CI now installs the toolchain with the runner's own `rustup`
      (whether `rustup` is on the runner is confirmed by the first run after the push).
