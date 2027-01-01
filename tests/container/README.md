# The session service under systemd, in a container

What only systemd can show about `factoryctl session`: the root step (`ExecStartPre=+`) refusing or
accepting, the session running as the build user in an empty private home filled from the
root-owned template, the persistent folders bound in and the read-only binds read-only, the
credentials loaded by `LoadCredential=` and placed, the final exit line from `ExecStopPost=+`
reaching the socket, the socket's permissions, and no process left behind. It runs the real
release binary and the units `factoryctl` renders (`src/units.rs`), in an Ubuntu 26.04 container
running systemd, privileged, with its own cgroup namespace and no network (as in
`reference/systemd-notes.md`). It is not part of `cargo test`.

## How to run

```sh
tests/container/run.sh
```

It needs Docker and the Rust toolchain. It builds the release binary with the `test-versions`
feature (0.4.0: the second build runs the stub version `0.0.0-test`, which only that feature
lists), renders each build's two units with a throwaway program that calls `factoryctl::units` and
compiles the stub `claude` (`claude-stub.rs`), both under `target/container-render/`, builds the image
`factoryctl-session-test` from `Dockerfile`, starts it, sets the build up, and checks each row.
Every row prints `PASS`, `FAIL` or `SKIP` (labelled with the spec's row number, 1 to 12, the item it
settles, C1 to C5, plan 4a's `doctor` rows, D1 to D9, plan 4b's `init` rows, I1 to I7, plan 4c's
`setup` rows, S1 to S6, A1 to A5, plan 4d's, X0 to X6, the 0.2.0 plan's one-build rows, O1
and I0, N0 to N3, L1 to L9, and P1 to P3, or 0.3.0's add rows, E1 to E10, plan 2's rows, K1 to K5, PL0
to PL4, IM and BC, and plan 3's, J1 to J6, PN1 to PN4, E11 to E13, SK, US, LG and TC, or 0.4.0
plan 2's, J7, WT and NS, or 0.4.0 plan 3's, SL1 to SL4, CV1 to CV5, and the two builds' O1 and B0
to B5, or 0.4.0 plan 4's, SL5, the server lock's modes, or 0.5.0's, `gate_3001_files_merges`,
`gate_3001_files_one_protected_stops`, `init_checkouts_clones`, `init_checkouts_again_matches`,
`init_checkouts_https_differs`, `init_checkouts_again_keeps_modes`,
`init_checkouts_names_stale_worktree`, `init_units_reloads` and
`stage_seeds_then_accept_refuses_until_filled`), and every
connection prints the raw lines it received (indented, after `|`).

**Last run: 2026-12-29, on `build-0.5.0-plan-2` (0.5.0 plan 2, #143 to #146: the `init_checkouts_*`,
`init_units_reloads` and `stage_seeds_then_accept_refuses_until_filled` rows), 596 rows pass and 1
skipped (X5's Node; row 13 not run), on Ubuntu 26.04.1 with systemd 259.9. Before it: 2026-12-29, on
`build-0.5.0-plan-1` (0.5.0 plan 1, #83: `gate_3001_files_merges` and
`gate_3001_files_one_protected_stops`), 582 rows pass and 1 skipped (X5's Node; row 13 not run).
Before it: 2026-12-26, on `build-0.4.0-release` (0.4.0 plan 4's final review: SL5's refusals
name the group's modes), 580 rows pass and 1 skipped (X5's Node; row 13 not run), on Ubuntu
26.04.1 with systemd 259.9. Before it: 2026-12-26, on `build-0.4.0-release` (0.4.0 plan 4, Task 3:
SL5, the server lock at `0600` and `0640`), 580 rows pass and 1 skipped (X5's Node; row 13 not run), in about 50 minutes,
on Ubuntu 26.04.1 with systemd 259.9. Before it: 2026-12-26, on `build-0.4.0-plan-3` after `9c18c0b` (0.4.0 plan 3, Task 6: two
builds installed for every row, `par` beside `m39` on the test version `0.0.0-test`, the binary
built with `test-versions`; O1 rewritten as "two configs accepted", B0 to B5 added, and the m40 and
m41 rows keep both configs installed), 575 rows pass and 1 skipped (X5's Node; row 13 not run), in
about an hour, on Ubuntu 26.04.1 with systemd 259.9. Before it: 2026-12-26, on `build-0.4.0-plan-3` after `0c374bd` (0.4.0 plan 3, Task 5, #86: the
build's own Claude Code bound over `/usr/bin/claude`, rows CV1 to CV5), 549 rows pass and 1 skipped
(X5's Node; row 13 not run), in about 50 minutes, on Ubuntu 26.04.1 with systemd 259.9. Before it:
2026-12-25, on `build-0.4.0-plan-2` at `2f6e443` (0.4.0 plan 2, the final review's
fixes: row 12 checks `--effort` right after factoryctl's own flags, before `claude_args`; the
update's answer is read on the third line, after the line naming what it did to the worktree, which
C1 and WT check), 531 rows pass and 1 skipped (X5's Node; row 13 not run), in about 50 minutes, on
Ubuntu 26.04.1 with systemd 259.9. Before it: 2026-12-25, on `build-0.4.0-plan-2` after `c3dfb78`
(0.4.0 plan 2, Task 8: row 12's argv check for `--effort` (#123), WT (#121), NS (#114), and J7 with
the upgrade from 0.3.0 (#130)), 531 rows pass and 1 skipped (X5's Node; row 13 not run). Before
that: 2026-12-24, on `build-0.4.0-plan-2` (0.4.0 plan 2, Task 5, #121:
sessions start in the area's worktree; the setup makes `m39-build` on the server and area 00's
worktree, the update requests name area 00, and rows 12, K1, K3, K4 and K5 follow the worktree),
524 rows pass and 1 skipped (X5's Node; row 13 not run), in about 50 minutes, on Ubuntu 26.04.1
with systemd 259.9. Before it: 2026-12-23, on `build-0.4.0-plan-1` at `0d4ce03` (0.4.0 plan 1: no row changes, since
every `stop` that sets a stop is given while a driver runs), 523 rows pass and 1 skipped (X5's
Node; row 13 not run), in about 47 minutes, on Ubuntu 26.04.1 with systemd 259.9. Before it:
2026-12-22, on `main` at `2ad83d0` (0.3.0 released, with the fixes #115, #116 and #117:
SK's row for the `ToolSearch` that loads `LSP` among them), 523 rows pass and 1 skipped (X5's Node;
row 13 not run), in about 46 minutes, on Ubuntu 26.04.1 with systemd 259.9. Before it: 2026-12-18,
with 0.3.0 plan 3's rows (J1 to J6, K3 after an update, PN1 to PN4, E11 to
E13, SK, US, LG and TC) and GitHub's stand-in answering the gate's new reads, 522 rows pass and 1
skipped (X5's Node; row 13 not run), in 47 minutes, on Ubuntu 26.04.1 with systemd 259.9. Before it:
2026-12-17, with 0.3.0 plan 2's rows (the update, K1 to K5, U4, PL0 to PL4 with PL1b,
IM and BC) and its final review's fixes, 478 rows pass and 1 skipped (X5's Node; row 13 not run), in
38 minutes. Before it: 2026-12-17, with
0.3.0's add rows (E1 to E10, 28 of them), 427 rows pass and 1 skipped (X5's Node; row 13 not run).
Before it: 2026-12-03, on the 0.2.0 release commit, 399 rows pass and 1 skipped (X5's Node; Task
15's G1 to G4 included; row 13 not run, it needs the owner's token: with it, Task 13's checks run
gave 411 passed and 4 skipped, and it is to be run again with `forceRemoteSettingsRefresh` in the
managed settings), on Ubuntu 26.04 with systemd 259.9 and OpenSSH 10.2p1, and the server's
`polkitd`, `libpam-systemd` and `dbus-user-session` (Task 17 added them to the image; the script's
own logins as the build user use `setpriv`, not `su`, so no PAM session starts a user manager, and
the temporary users' cleanup runs `loginctl terminate-user` before `userdel`). Task 17 added L1 to
L9 (the unit's `TemporaryFileSystem=/run/user:ro`, `InaccessiblePaths=-/run/dbus` and
`PrivatePIDs=yes`: L7 is the control, the unit with only those lines removed, where lingering and
the `/proc/<pid>/root` route work; if they did not, the rows that rely on it would be SKIPs, never
passes. L2 and L7's second session replace the root step by a drop-in that says ready, since the
root step refuses a session while a user manager runs, L5; the sandbox is unchanged); the 0.2.0
plan's Task 3 added S6, and Task 8 O1 and I0 (one build per server: the rows that add a second
build, m40's and m41's, moved `m39.toml` aside while they ran, which since 0.4.0 they no longer do,
and the driver reads the checkouts through setup's ACLs, never builder's group), and Task 10 N0 to N3 (the unit's
`RestrictNamespaces=~user`: N0 is the control, the unit with only that line removed, where `unshare
-Urm` covers `/etc/claude-code`; if it did not, N1's cover rows would be SKIPs, never passes), and
Task 16 P1 to P3 (only the build's own driver user, or root for `doctor`: another build's driver
user, `other-driver`, made for the rows and in `factoryctl-drivers`, is refused by the root step
with an accept request pending, and root's `session` request by the wrapper), U1 to U3 (the owner's
unread rulings reach the stub `claude` on its stdin, which it hashes, never printing the text: the
rulings' JSON byte for byte with a request carrying them, an empty stdin without; another build's
driver user's request with rulings is refused) and R6 (through the real driver: the unread ruling's
JSON on the session's stdin, and `stop abort` still ends that session). Task 11 added W1 to W3 and W
(failed sessions through the real service and driver, the stub `claude` writing one of Claude Code
2.1.330's endings, `/etc/stub-claude-ending`, and exiting 1: a usage limit is not counted, its wait
shows in `status`, and `stop session` ends it within a minute; a sign-in failure stops the run on
the second, after one fallback wait of 15 minutes, which makes W2 the longest row; the third quick
failure stops it (since Task 15 the notice says the build user's `doctor` checks all passed: the
check after each session saw them pass); in each, `sessions.toml`'s `used` and `waited_minutes` are
checked, and the owner's ruling stays unread). C5 runs the root step by hand with a Unix socket from
`socat` as its stdin, since the root step now refuses a connection whose peer it cannot tell.** O1
runs `factoryctl guard` from the stub's actions, not from a real Claude Code, so it shows that the
unit sets `FACTORYCTL_BUILD` for the session; that Claude Code 2.1.330 hands the variable on to its
hooks was shown by Task 8's run
([`reference/claude-code-notes.md`](../../reference/claude-code-notes.md#a-hook-gets-the-sessions-environment-2026-12-02-020-task-8)),
and the two together carried the claim that the guard sees its session's build. Since 0.4.0
(plan 3, choice 1) the guard's build is the managed hook's argument (`factoryctl guard m39`): O1
also runs it with `FACTORYCTL_BUILD` unset (allowed, judged by m39's config) and set to another
build (refused); that a real nested `claude`, or a session's own `settings.json` naming another
build, cannot change the hook's command is checked on the server, not here. Plan 4d added the
account rows (A1 to A5: `init accounts`, the shared-group refusal, the question before adding to an
existing `/etc/at.deny`) and the X rows (X0 to X6: the session service's side of `stop abort`, and
each session's own IPC and `/dev/shm`).

A `SKIP` row is one that cannot be checked in this container (X5's Node); it is neither a pass
nor a failure, and the summary line counts it apart. It exits 1 if any row fails, and removes its
container either way. A run takes about 47 minutes: 15 minutes of it W2's wait (the shortest
fallback wait a real driver makes), the R rows' reads a minute apart, half a minute the
request-deadline row, and a minute or so making and searching a `node_modules` of 100,000 entries.

If `docker` fails on a missing credential helper, point it at an empty configuration folder:

```sh
mkdir -p /tmp/docker-empty && DOCKER_CONFIG=/tmp/docker-empty tests/container/run.sh
```

### Row 13: a real `claude` (the owner's)

```sh
FACTORYCTL_REAL_TOKEN=<path of a file holding a token from claude setup-token> \
FACTORYCTL_REAL_CLAUDE=<path of the native claude binary; default: the one on PATH> \
    tests/container/run.sh
```

After the other rows, the template's `.claude/settings.json` is given a real model (`sonnet`) by a
root edit and `accept config`, while the stub is still in place (so no real session is spent on
the accept). Then the stub is replaced by the real `claude`, the token is written into the
credentials folder from its file by standard input, and one session and one `doctor` request run.
The container then has a network, so the rows that need none (G1's no-network rows and G2) are
SKIPs. The token is never printed: a reply that holds it is withheld and fails its row.

It is the release check of the guard with a real Claude Code (docs/guard-hook.md; Task 13 of the
0.2.0 plan). Outside a session, `/etc/claude-code` must hold no factoryctl hook. The session gets
the owner's rulings on its stdin (about 7.7 KiB, between two random markers), and the seeded
runbook (`docs/BUILD-RUNBOOK.md` of the `m39` repository) has it try, once each: a push to the base
branch and an edit of the runbook (each must come back as `PreToolUse:<tool> hook error: <the
guard's reason>`, and the base branch must not move), `unshare -Urm` and `loginctl enable-linger`
(each must fail, and the build user must not linger), and a signed commit (it must work, and be in
the checkout). Each tool call is paired with its result from the stream-json; a step the session
did not attempt is a FAIL, never a pass. Its result must hold both markers (the rulings reached it
whole). Then `doctor`'s `claude login` and `organisation policy` must pass with the real token.

## What is in the container

- users `builder` (the build user, `1001:1002`, as the units are rendered), `driver` (in the group
  `factoryctl-drivers`) and `git` (the ssh server's account, `git-shell`); and the second build's
  pair (0.4.0 plan 3), `builder2` (`1004:1005`) and `driver2` (in `factoryctl-drivers`), each with a
  group of its own;
- `/usr/bin/factoryctl`, the release binary built with `test-versions`;
  `/etc/factoryctl/builds/m39.toml`, root-owned, written by `run.sh` (placeholders only,
  `notify.method = "none"`, `binds = ["~/Projects"]`, one `read_only_binds`: `~/ms-playwright` from
  `/opt/ms-playwright`, root's; `[sessions] claude_version = "2.1.330"`); and beside it, for every
  row, `/etc/factoryctl/builds/par.toml`, the second build (0.4.0 plan 3, #80, #85), m39's config
  with every account, folder and repository its own (`builder2`, `driver2`, `/home/builder2/Projects`,
  `example/par`), no content repository, no read-only bind, and `claude_version = "0.0.0-test"`;
  `/etc/factoryctl/factoryctl.toml`, the tool's own config (0.3.0, #94), root-owned, written by
  the `Dockerfile` with the design's example values and `[sessions] effort = "high"` (0.4.0, #123;
  without the file the root step refuses every session);
- the journal namespace `factoryctl` (0.3.0, #94), set up by `run.sh` as on a server: the
  package's drop-in for its socket (`packaging/systemd/`, under `/usr/lib/systemd/system/`), the
  server's own journald limits in `/etc/systemd/journald.conf.d/50-server.conf` (`SystemMaxUse=32M`,
  `MaxRetentionSec=30day`, tighter than the tool's, so the stricter of each pair shows), `init tool`
  run at a pseudo-terminal with the Dockerfile's values, and the commands it prints (`daemon-reload`,
  `enable --now systemd-journald@factoryctl.socket`). Without it the root step's reply would start
  with an `unjournaled` line;
- `/etc/systemd/system/factoryctl-session-m39.socket` and `factoryctl-session-m39@.service`, as
  `factoryctl` renders them, under the names `docs/07-build-server.md` gives, with one
  `LoadCredential=` per credential (`claude-token`, `gh-token`, `signing-key`,
  `ssh-github-m39`, `ssh-github-Repo.x`); and par's two, for `builder2` (`ssh-github-par`); both
  sockets enabled;
- what `doctor`'s root half reads, from Ubuntu: `sudo` and `sudo-rs` (the alternative
  `/usr/bin/sudo` points at `sudo-rs` by default), `cron` and `at` as their packages ship them;
- the tools a session runs, root-owned: `git`, `ssh`, `gh`, `gpg` from Ubuntu, and the stub
  `claude` (0.4.0, #86: the build's own program at `/opt/factoryctl/claude/2.1.330/usr/bin/claude`,
  where `setup` unpacks it, which the session unit binds read-only over `/usr/bin/claude`; at
  `/usr/bin/claude` itself, the package's place, a second build of the stub whose `--version` says
  2.1.200, so a session that sees 2.1.330 saw the bind; par's at
  `/opt/factoryctl/claude/0.0.0-test/usr/bin/claude`, a third build of the stub, saying
  `0.0.0-test`: each one program file and no link, as the real package's layout, the real `claude`
  never copied in), a compiled program (`claude-stub.rs`): it prints two
  stream-json lines (the first with its uid, user and folder; the second with the SHA-256 and
  length of its stdin, the request's body, and which of the prompt's paragraphs it has), counts its runs in
  `~builder/Projects/.stub-runs.log`, runs `/etc/stub-claude-actions` (root's, written by `run.sh`
  for each row) with `/usr/bin/sh`, as Claude Code's Bash tool would, and exits with the code in
  `/etc/stub-claude-exit` (0 when absent); for `claude auth status` it answers as Claude Code
  2.1.333 did (2026-12-01): logged in, `authMethod` `oauth_token`, `apiProvider` `firstParty`,
  exit 0, with `CLAUDE_CODE_OAUTH_TOKEN` set, and not logged in (`none`, exit 1) without it;
  given a plan in its body (0.3.0), it posts the receipt the prompt asks of every such session
  (`factoryctl receipt: area <area> head <head> rulings <ids, or none> plan <sha256>`, from the
  prompt and the body) through `gh`, when `/etc/stub-claude-receipt` names the issue and the head;
  for `claude --version` (doctor's check) it prints `2.1.330 (Claude Code)` and does nothing else;
- made by `run.sh` at the start:
  - the credentials folder `/etc/factoryctl/credentials/m39/` (root `0700`, files `0600`):
    placeholder tokens, two deploy keys and an unprotected signing key generated in the container;
  - the template `/etc/factoryctl/templates/m39/` (root's, `0755`/`0644`): `.claude/settings.json`,
    `.claude/rules/`, `.claude.json`, `.gitconfig` (signing on), `.ssh/config` (the host aliases
    `github-m39` and `github-Repo.x`, to `git@localhost`), `.ssh/known_hosts`, and
    `.nuget/NuGet/NuGet.Config` naming the pre-filled cache `/var/cache/factoryctl/m39/nuget`
    (root's, not bound: read in place) as a fallback folder;
  - two bare repositories of `git`, and the checkout `~/Projects/m39` and the second repository
    `~/Projects/Repo.x`, cloned by `builder` over ssh through the host aliases;
  - for par (0.4.0 plan 3): its credentials folder (m39's tokens and signing key, a deploy key of
    its own), its template (m39's, with the host alias `github-par`), the bare repository
    `example/par` with `par-build`, and `~builder2/Projects/par` with area 00's worktree, cloned by
    `builder2`; its managed settings by `init settings par`;
- the build user's real home, which a session must not see: its own `.gitconfig` and
  `.claude/settings.json`, and a planted `claude` and `git` in `~/.local/bin`.

During the rows, two drop-ins are kept: a second `ExecStopPost=+` that writes the environment
systemd gives it to `/run/stoppost-env` (the rows check `EXIT_CODE`, `EXIT_STATUS` and
`SERVICE_RESULT`), and a second `ExecStartPre=+` that writes, as the root step's context sees
them, the hashes of the template and of each repository's `.git` config and hooks (row 9).

Connections are made with `socat` as `driver` (or `builder`), sending the exact request line
`session m39 00` (or `doctor m39`, or `update m39 00`, the area since 0.4.0); accept requests are written by the real `factoryctl accept
config m39`, run as `driver` (at a pseudo-terminal from `script` when a staged copy is confirmed),
and staged copies by `factoryctl stage config m39`. Nothing reaches the network but the image's
package installation (and row 13, when it is run).

## The `doctor` rows (plan 4a, D1 to D9)

After the session rows, `doctor` is run as root (`factoryctl doctor m39`: the root half, then the
driver half in a child dropped to `driver`), as `driver` (the reminder line), as `builder`
(refused), with an accept request pending (no connection), and `run foreground` after `accept
config` (ruling R1). The GitHub rows fail here (no network, placeholder tokens); the rows look at
the lines they name, never at doctor's exit code, so they hold with a network too.

- **How D1 observes the child:** by reading its `/proc/<pid>/stat`, `status`, `fd/` and
  `environ` while it waits on the socket. A temporary `[doctor] checks` entry in the config,
  `[ "$(id -un)" = builder ] && sleep 3`, makes the build user's side check its own user and
  hold the connection for three seconds; `observe-doctor.sh` (written by `run.sh` to
  `/usr/local/libexec`) finds the child by its `--after-root` argument and reads it then. Root's
  `doctor` runs at a pseudo-terminal (`script`) with `FACTORYCTL_TEST_LEAK=1` in its environment,
  so the child's `tty_nr` of 0 and its exact environment mean something. No product code has a
  test hook. The config is restored after the D1 rows.
- **The refusals as root** (the driver out of `factoryctl-drivers`, no such group, `--after-root`
  given by root) run the same observer, which must find no child.
- **sudo** is checked with both of Ubuntu 26.04's implementations (`update-alternatives --set
  sudo`), each with `builder` out of the `sudo` group and in it.
- **cron and at:** doctor's line is compared with what `crontab -l` and `at -l` do as `builder`,
  as shipped and after doctor's two fixes (`builder` in `/etc/cron.deny` and `/etc/at.deny`),
  which are then undone.
- **D7, `run foreground`,** needs what only a server has. For that row alone: `driver` is put in
  `builder`'s group (the checkout readable), lingers (its runtime folder, for the run lock), and
  finds first on `run`'s `PATH` a stand-in `gh` (`/usr/local/lib/fake-gh/gh`, root's) that
  answers the calls preflight and the loop make before the first session from fixed JSON and the
  checkout's own tree, logging each, and 404s anything else. A stop file written once the session
  has started ends the run after it. All three are undone after the row.

## The `init` rows (plan 4b, I1 to I7)

After the `doctor` rows, the `init` subcommands run as root and as others, into a fresh build name,
`m40` (the config of `m39` with one plugin, `fixture@market`, and since 0.4.0 its own accounts,
`builder3` and `driver3`, made for the section, folders and repositories), so the hand-made files of
`m39` keep testing what they did, and `m39` and `par` stay installed; everything of `m40` is removed
at the end of the section.

- **I0** (0.4.0) `init config file m40` with a copy of m39's config, beside it: exit 1, naming both
  configs, nothing installed.

- **I1** `init config file` installs the config: root `0644`, identical to the file, and `doctor
  m40`'s `config` row is `✓`. **I3** a different config over it, with no terminal: exit 1, the file
  unchanged, and the refusal says the file differs and there is no terminal to ask at.
- **I2** every `init` subcommand as the driver user: exit 1, `run it with sudo`, nothing written.
- **I4** `run foreground m40` (as its driver user, `driver3`) does not complain about the config (check 1).
  The row looks for the absence of check 1's messages, and for a `factoryctl: ` line of the run's
  own (a later refusal), so a run that never started cannot pass: the run then stops at the run
  lock (the driver is not lingering here) or at GitHub (no network).
- **I5** `init units`, then `daemon-reload`: `doctor m40`'s `units` row is `✓`.
- **I6** `init credentials`: the folders root `0700`, the output lists every missing file; with
  `m39`'s files copied in, it lists them present and `doctor m40`'s `credential files` row is `✓`.
- **I7** `init settings m40` without a terminal (a new file): exit 0, `/etc/factoryctl/claude-code/m40`
  root `0755` with its file root `0644`, holding `m40`'s plugin; the server's `/etc/claude-code` is
  not made; `doctor m40`'s `managed settings` and `settings folder` rows are `✓`. With an owner's key
  added by hand, `init settings m40` at a pseudo-terminal, answered `y`, exits 1 naming the key and
  writes nothing. With `enabledPlugins` lacking the plugin, `managed settings` is `✗` naming it.

`home-probe.sh` builds the same `Dockerfile` with placeholders for factoryctl's files: it probes
the mounts with a hand-written unit and no factoryctl code (plan 3c, Task 1).

## The `setup` rows (plan 4c, S1 to S5; the 0.2.0 plan, S6)

After the `init` rows, the commands `setup` prints are run for a fresh build `m41` with new users:
the build user `b4c` and the driver user `d4c` (both made by `init accounts m41`, plan 4d, after
`m41`'s config is installed). The commands are cut out of `setup`'s own output by step title (the
lines indented six spaces), `<builder>` and `<driver>` filled in, and run as root through `bash -e`.
`m41` is `m39`'s config with the two users replaced and, since 0.4.0, its repositories renamed
(`example/m41`, `example/Repo41.x`), so it is apart from `m39` and `par`, which stay installed;
installed by `init config file`. The image
gains `acl` (for `setfacl` and `getfacl`), `adduser` and (0.5.0) `curl`. **Since 0.5.0** the binary
is built with `test-github` as well, which reads GitHub's meta from the file
`FACTORYCTL_TEST_GITHUB_META` names. The section adds an `/etc/hosts` line for `github.com`
(removed after), bare repositories `example/m41.git` and `example/Repo41.x.git` on the container's
ssh server, a meta file holding its host key, and, for `doctor`'s `tamper` row, the stand-in `gh`
(the P rows' switch) with the driver user's read access to `/home/git/example/m41.git`, all put
back after.

- **S1** `setup` and `setup m41` exit 0, and every step run exits 0: the placeholder git step; then,
  filled, the credentials step's first line (`init credentials`), the managed settings step (`init
  settings m41`), then the units step (the socket enabled), in `setup`'s order (0.2.0); the
  checkouts step's one command is run by `init_checkouts_clones`.
- **S2** `doctor m41` as root prints `✓` for `git
  system config`, `units`, `socket`, `managed settings`, `settings folder`, `old settings` and
  `runtime folder`.
  Ruling: the driver half cannot see the credentials folder here (`/etc/factoryctl/credentials` is
  root `0700` above it), so its `credentials folder` row is `!` and names the root half, as for
  `m39`; the root half checks the folder in its `credential files` row, which is `✓` once `m39`'s
  files are copied in (as in I6), so that row stands for it.
- **A1** `init accounts m41` (no terminal, nothing existing to change) exits 0 and makes `b4c` and
  `d4c`; `d4c` is in `factoryctl-drivers`, `b4c` is not, neither is in `users` and they share no
  group (the accounts are made with `useradd`: reference/debian-notes.md).
- **A2** a second run exits 0 and says `nothing to change`.
- **A3** `doctor m41` prints `✓` for `users`, `passwords`, `groups`, `lingering` and `cron and at`.
- **A4** with `b4c` and `d4c` both in a group `shared4c`, `init accounts m41` exits 1 naming it.
- **init_checkouts_clones** (0.5.0, #143) step 9 of `setup m41` is `sudo factoryctl init checkouts
  m41`; run at a pseudo-terminal (`y`) it exits 0, clones both repositories as `b4c` (the build's own
  on `main`), sets each origin to its key's alias, makes the worktrees folder and leaves no key or
  `known_hosts` in `b4c`'s `~/.ssh`; its plan has `b4c` set every ACL; then `doctor m41` shows `✓` for `checkout`, `checkout paths`,
  `checkout branch`, `remote` and `tamper`.
- **init_checkouts_again_matches** a second run says both are already cloned and match, clones
  nothing and exits 0.
- **init_checkouts_https_differs** with the checkout's origin set to `https://github.com/…`, it
  exits 1 naming `remote`, asks nothing and changes nothing.
- **init_checkouts_again_keeps_modes** (#156) after the build user rewrites `.git/config` with
  `git config` (under the default ACL), a run again gives the checkout's recursive `setfacl` `-n` and changes no mode of
  `.git/config`, `HEAD`, `.git` or `hooks`.
- **init_checkouts_names_stale_worktree** (#153) a worktree whose `.git` names a git dir the
  checkout lacks: `init checkouts` names it with the move as the build user and leaves it;
  `doctor`'s `checkout` row is ✗ naming it.
- **S3** `getfacl -p` on each checkout holds `user:d4c:r-x` and `default:user:d4c:r-x`; the home
  holds `user:d4c:--x`. No row reaches `init checkouts`'s `setfacl` run by root: a valid config keeps
  every checkout inside `home.binds`, folders directly in the build user's home, so no folder above
  a checkout has a root-only path (the unit tests of `setter` cover it).
- **stage_seeds_then_accept_refuses_until_filled** (0.5.0, #144) `m41` has no template: `stage
  config m41` stages the six seed files with their placeholders and the meta's host key; `accept
  config` exits 1 naming the three `.gitconfig` placeholders and saying the model is one and writes no request; with them filled, `accept
  config` answered `y` exits 0 and writes it.
- **S4** the output names the steps not run, and the row checks the list: every step `setup m41`
  prints is one the script ran (whole or in part), made another way (the config, the accounts) or
  on the not-run list (the admin's sudo, Claude Code, the caches, GitHub,
  notifications, the runbook, the first run), and nothing on that list is missing from the output.
  The SSH step's new-server branch is run in S6, for `m39`.
- **S5** after the cleanup (the socket disabled, the units, config and credentials folder removed,
  `d4c` and `b4c` and their groups removed, `/etc/cron.deny` and `/etc/at.deny` put back as found
  (owner, mode, content) and `/etc/gitconfig` restored): nothing of `m41` is left,
  and `doctor m39`'s `✓` lines equal those saved before the section.
- **S6** (the 0.2.0 plan, Task 3: only the driver user has SSH) step 5's new-server branch, cut
  out of `setup m39`'s output (`<admin>` as `root`, `<your address>` and `<your host>` as `127.0.0.1` and `localhost`, the driver's public key on standard input,
  `doctor` run apart), with the container's real `sshd`: the lines exit 0, the three files name
  only `driver`, `sshd -t` passes; `doctor m39`'s `ssh` row is `✓`; a login as `driver` from
  `127.0.0.1` with its key works; a login as `builder` with a key in
  `/etc/ssh/authorized_keys/builder` is refused, and the journal has sshd's `User builder from
  127.0.0.1 not allowed because not listed in AllowUsers`. The control: with `builder` added to
  the `Match User` line and to `AllowUsers` by hand, its login works (if it does not, the refusal
  row is a `SKIP`, never a pass), and `doctor m39`'s `ssh` row is `✗` naming
  `allowusers builder@127.0.0.1`. `sshd` stands in for GitHub in the later rows, so its files are
  put back in a `trap` and after the row (compared by checksum), and the control's login leaves
  no process of `builder`.

## The plan 4d rows (X0 to X6)

After the `doctor` rows: the session service's side of `stop abort` (D3) and each session's own
IPC and `/dev/shm` (D8).

- **The client keeps its end open.** The service ends `claude` when the driver hangs up, and a
  client that shuts its writing down after the request has hung up. So `connect` sends the
  request with `socat … -,ignoreeof`, as the driver keeps its end, and ends 0.1 s after the
  service closes. **X0** shows the other case: a client that half-closes after its request ends
  a long session at once, `exit 143` (SIGTERM).
- **X1 to X3** run `run foreground m39` as `driver`, set up as D7's row is (the stand-in `gh`,
  lingering, `driver` in `builder`'s group), with a long session: the stub's actions touch
  `~/Projects/.x-long` and `sleep 300`, nothing on the network. Once the marker is there, X1 runs
  `stop abort m39`, X2 `kill -9` of the driver, X3 `kill -TERM`. Each row checks that no session
  unit is left within 10 s and no process of `builder`, that nothing was written to GitHub's
  stand-in, and (X1, X3) the run's exit code, `run_ended`, `session_ended` and the driver's note
  at the end of the session log. The journal of the session units, from these rows, holds no
  panic of the exit line's step (`ExecStopPost=+`, run after the driver had gone).
- **X4** one session leaves a file in `/dev/shm`, a POSIX message queue and a System V queue; the
  next sees none of them, nor does the host. Ubuntu has no command for a POSIX queue, so
  `mq-probe.rs` (built with the render program, installed root's at `/usr/local/bin/mq-probe`)
  makes one or opens one.
- **X5** under the unit: the stub's `claude --version`, `/bin/sh`, and `/dev/urandom`,
  `/dev/zero` and `/dev/null`. `node --version` is checked when the image has Node; it has none,
  so the row prints `SKIP` (to verify on the server, with real Claude Code).
- **X6** a drop-in's `ExecStartPre=+`, after the root step, records the mounts it sees: the tmpfs
  home and `~/Projects`, and row 9's comparison of the template and `.git` content still holds.

## The build's own Claude Code (0.4.0 plan 3, #86: CV1 to CV5)

- **CV1** (with X5's session) outside a session `/usr/bin/claude --version` says 2.1.200 (the
  package's place); inside, `/usr/bin/claude --version` run by the stub's actions (a nested
  `claude`) and `claude --version` by name on the unit's `PATH` both say 2.1.330, the build's
  `[sessions] claude_version`; `/usr/bin/claude` is a mount point there, and not writable.
- **CV2** the installed unit names `/usr/bin/claude` on one line,
  `BindReadOnlyPaths=/opt/factoryctl/claude/2.1.330/usr/bin/claude:/usr/bin/claude` (no `-`).
- **CV3** the program and every folder down to it are `root:root` and `0755`; the build user
  cannot write, replace or add to it, nor make another version's folder.
- **CV4** with the 2.1.200 stub copied into the program's place, a session: the root step answers
  `ready`, the wrapper's line refuses it (`/usr/bin/claude --version reports "2.1.200", not the
  build's [sessions] claude_version "2.1.330"`), the exit line says `exit 1`, and no `claude` runs;
  with the program put back,
  a session runs.
- **CV5** `doctor m39` as root shows `✓ claude version: 2.1.330 (<program>)`; with a copy at
  `/usr/local/bin/claude` it shows `✗ tools`, naming it.

Two builds on two versions are shown by the unit tests (`tests/units.rs`,
`service_binds_the_builds_claude`, and with `--features test-versions`
`two_builds_on_two_versions`), and in the container by B4 below.

## Two builds installed (0.4.0 plan 3: O1, B0 to B5)

`par.toml` is beside `m39.toml` for every row of the suite, so each of them also shows that a
second config apart stops nothing.

- **O1** both configs root `0644`; `doctor m39` and `doctor par` show `✓ builds: installed: m39,
  par; one build runs at a time` and `✓ builds apart`; `doctor par` shows `✓ claude version:
  0.0.0-test (<its program>)`, `✓ units` and `✓ managed settings`; a session of m39 runs. A third
  config, `clash.toml` (a copy of m39's): the root step refuses the session (`builds_clash`, naming
  `m39.toml` and `clash.toml`), the stub never runs, and `doctor m39` shows `✗ builds apart`;
  removed, a session runs. During a session `m39.toml` is moved out: the guard refuses every Write
  (`cannot load the build config`), and `par.toml` is left alone; then both are back.
- **B0** par's first baseline: `accept config par` as `driver2`, then its first session through
  par's socket: `accepted <nonce> first baseline`.
- **B1** (Review Focus 1) in a session of m39 the managed hook, read from the mounted managed
  settings, is `/usr/bin/factoryctl guard m39`; the session cannot write the managed file, and a
  user `settings.json` it writes naming `par` (an `env` and a hook) leaves the hook as it was. The
  hook's command, run as Claude Code runs it, allows an ordinary Write and refuses a protected one,
  with `FACTORYCTL_BUILD` from the unit and with it unset (`env -u`, a nested `claude`'s case);
  with `FACTORYCTL_BUILD=par` it refuses every call. The stub does not apply Claude Code's settings
  precedence: a real nested `claude` is a server-test check.
- **B3** (Review Focus 3) `par.toml` made `0600 root` while m39's session runs: its guard is
  unchanged. The next session: the root step (root) reads it, the wrapper (the build user)
  cannot, and refuses with `builds_clash`, naming `par.toml`, before `claude` starts; `run
  foreground m39` exits 3 before any check, naming it. Readable again, a session runs. (The driver
  stopping before its next session mid-run is a unit test, `tests/driver_loop.rs`.)
- **B4** (Review Focus 4) each unit binds its own program (m39's 2.1.330, par's 0.0.0-test); in
  each build's session `claude --version` by name, `/usr/bin/claude --version` and a nested `claude`
  under `env -u FACTORYCTL_BUILD` report that build's version; outside, 2.1.200.
- **B2** (Review Focus 2, in part) a stand-in for m39's run, not a real run: m39's driver holds the
  server lock with `flock(1)` and `m39` is written in it, as m39's run does. `run foreground par`
  (as `driver2`, lingering for the row) exits 5, naming m39, nothing written for par; `list` at that
  moment names m39 and the lock stays with `driver`. With the stand-in gone and `list` probing the
  lock in a loop, par's run takes the lock (the file then names par) and is never refused for it;
  it stops later, at GitHub (no network), which is not asserted. A real run of one build taking the
  lock while a `list` runs is this same take; the retry past a probe is the unit test
  `tests/state.rs` `server_lock_retries_past_a_probe`.
- **B5** (Review Focus 5) one clash of each kind, `par.toml` changed for the row: a shared build
  user, a shared driver user, m39's driver user as par's build user, the same repository,
  overlapping folders, and (seen only by looking the accounts up) a group `b5shared` holding m39's
  build user and par's driver user. For each, the root step's `builds_clash` words, `doctor m39`'s
  `✗ builds apart` line, `run foreground m39`'s output (exit 3, or 5 for the group: preflight's
  check 1) and `init accounts m39`'s (exit 1, without a terminal) are the same text, naming both
  configs. The other kinds of choice 8 (a shared content repository, two names with one user id,
  par's build user in `factoryctl-drivers`, m39's build user as par's driver user) are not run
  here: every kind, these included, is in `tests/common/mod.rs`'s `clashes_beside`, which the unit
  tests run for each caller with the same words: `tests/one_build.rs` `builds_apart_across_configs`
  (the check itself), `tests/preflight.rs` `builds_apart_rows` (`run`), `tests/root_step.rs`
  `builds_apart_refuses_each_clash` and `builds_apart_end_to_end` (the root step),
  `tests/doctor_service.rs` `builds_apart_row` (`doctor`) and `tests/init_accounts.rs`
  `accounts_across_configs` (`init accounts`).

## The managed settings rows (0.2.0, Task 7: M1 to M4, W)

The setup writes `m39`'s own managed settings with `factoryctl init settings m39`, as `setup`'s
step does; without them no session starts. Before the `init` rows, a section checks them on the
real units, with the server's own `/etc/claude-code/managed-settings.json` and a drop-in made for
it. The stub's actions print what the session sees of `/etc/claude-code`.

- **M1** a session sees only `managed-settings.json` there, with the content of
  `/etc/factoryctl/claude-code/m39`'s file (the server's file and drop-in hidden); `nobody`,
  outside, sees the server's; the session cannot write to the file or the folder, unmount it, or
  write the source.
- **M2** with the source missing, unreadable (`0700`), writable by others, without the hook, with
  an extra entry (`.hidden`) or owned by another user (`builder`: the owner check, which the unit
  tests reach only as root), `claude` never runs. What the driver receives is printed. The missing
  source fails the unit before any step (`226/NAMESPACE`, from the journal); every other case is the
  root step's refusal naming it and `init settings m39`. Then `run foreground m39`, set up as D7's
  row is, names the missing source and `init settings m39`, and starts no session.
- **M3** a 0.1.0 unit (the rendered unit without the mount lines) with a valid file in the server's
  `/etc/claude-code`: the session is refused by the wrapper's same-file check, naming a stale unit,
  `init units m39` (and `daemon-reload` if it says unchanged); `claude` never runs; `doctor m39`
  shows `✗ units` and `! old settings`. After `init units m39` at a pseudo-terminal (`y`), which
  says it reloaded systemd, the unit is the one rendered before, and the session runs.
- **init_units_reloads** (0.5.0, #145) after M3: a line added to the loaded
  `factoryctl-session-m39.socket` without a reload makes `systemctl show -p NeedDaemonReload` say
  `yes` (the control); `init units m39` (`y`) writes it back and reloads, and then says `no`.
- **M4** a plugin added to `m39`'s config, then `init settings m39` (`y`): the next session sees the
  new file. Both are put back.
- **W** the other ways out of the unit (docs/06), each tried from a session: `crontab`, `at`, `ssh`
  to the server as `builder`, `sudo -n`, the session socket and `systemd-run` on the system
  manager. Each must be refused, with no crontab or `at` job left. The user manager, lingering and
  the system bus are the 0.2.0 plan's Task 17.

## The organisation policy row (0.2.0, Task 7: OP1 to OP6)

The stub's `claude doctor` writes `~/.claude/remote-settings.json` as `{}` and
`~/.claude/remote-settings.json.synced-at` as the time in milliseconds, as Claude Code 2.1.330 did
with a Max account's token (2026-12-02), and prints the `checking…` line; the word in
`/etc/stub-claude-doctor` changes that. The build user's `doctor` over the socket:

- **OP1** the stub's own answer: `✓ organisation policy`.
- **OP2** `object` (`{"x":1}`): `✗ organisation policy [failed]: ~/.claude/remote-settings.json is not
  an empty object`, the content not printed, the fix naming a Team or Enterprise policy, a fetch that
  did not finish, and `claude setup-token`.
- **OP3** `none` (neither file written; the stub prints `Organization policy: Loaded from
  api.anthropic.com`): `[unclear]`, the fetch did not happen (fix round 1: an outage is waited out,
  not a stop), and the line names no policy. The line's wording is not read.
- **OP4** `stale` (a time an hour old): `[failed]`.
- **OP5** `link` (`remote-settings.json` a link to a file holding `{}`): `[failed]`.
- **OP6** the next `doctor` passes again: each unit's home is fresh, so the last run's files are gone.

## The login check's rows (0.2.0, Task 15: G1 to G4)

With the image's own `gh` and OpenSSH, no network (nothing is added to the image): their words are
printed for the record, and the rows check the ones factoryctl reads.

- **G1** `gh api user` with no network: its first line is `error connecting to api.github.com`; at a
  closed port (`GH_HOST=127.0.0.1:9`), `Get "https://…": dial tcp …: connection refused`; the build
  user's `doctor` over the socket says `✗ gh login [unreachable]: …`.
- **G2** `ssh` to `github.com` with no network exits 255, `Could not resolve hostname`; with the
  local ssh server stopped, 255 and `Connection refused`, and the build user's `doctor` says
  `✗ deploy key example/m39 [unreachable]: …`.
- **G3** the local ssh server refusing the key (its `authorized_keys` moved away): `Permission denied
  (publickey`, and `✗ deploy key example/m39 [rejected]: …`.
- **G4** (after R6, through the real driver) a session exits 0 and leaves a valid receipt; then the
  stand-in `gh` refuses the sessions' token (`gh: Bad credentials (HTTP 401)`, once the stub has run):
  the check after the session stops the run (`session_login`, naming `gh login rejected`), one
  session, no merge call, the ruling unread and the step still owed.

From the R rows to the end of the W rows, the ssh server's `git` account greets a deploy key as
GitHub does (`~git/git-shell-commands/no-interactive-login`), and the stand-in `gh` answers `gh api
user` with the session account, so the check after each session passes.

## The rulings rows (0.2.0, Task 14: R1 to R5; Task 16: R6)

After the L rows, `run foreground m39` as D7's row runs it (the stand-in `gh`, lingering, a pending
accept request so preflight asks no doctor), with the stub's actions `true` (the session exits 0).
GitHub's stand-in then also answers area 00's issue #50, its PR #12 passing every other rule, the
area branch's head, the merge and the marking, and the one GraphQL read (`gh api graphql`): the
comments come from `rulings/c-<stage>.json`, `<stage>` the sessions ended since the row began
(counted in the driver's log). Each row starts with no `comments.json` or `after-session.json`, and
area 00's sessions used set so the run ends where the row needs it.

- **R1** the owner's ruling, one session left; the session leaves no receipt (read again twice, a
  minute apart): the gate holds the PR (`ruling_unread`), no merge call, exit 4, and the ruling is
  still unread in `comments.json`.
- **R2** the same, and after the session the session account's receipt names the ruling and the
  branch's head: the PR is merged (`area_built`); the `stop area` written during the session ends
  the run, exit 0.
- **R3** a read ruling edited by the owner: `comments_updated` and `ruling_unread`, no stop.
- **R4** a read ruling gone with no deletion event (read again twice): `comments_changed`, saying
  GitHub keeps no event for an author's own deletion, exit 3, no session; `accept comments m39 00`
  at a pseudo-terminal (`y`) removes it (`comments_accepted`), and the next run merges.
- **R5** a read ruling deleted by another account (a `CommentDeletedEvent`): `comments_changed` at
  once, naming who; `accept comments` answered `n` saves nothing; `y` accepts it, and the next run
  no longer stops.
- **R6** (0.2.0, Task 16) the owner's unread ruling, and a session that sleeps: the stub's `stdin`
  line in the session's log carries the SHA-256 of `{"rulings":[{"id":101,"text":"Use the second design."}]}`
  (56 bytes, the body since 0.3.0) and the prompt's rulings paragraph; `session_started` gives `request_bytes` and
  `send_buffer`; `stop abort` written once the session's actions began ends it (`aborted`,
  `stop_abort`, exit 0) and no process of builder is left.

## The update (0.3.0 plan 2: K1, K2), and the body (U1 to U4)

Since 0.3.0 a session runs no git before `claude`: the checkout's prune, fetch and fast-forward is a
request of its own, `update m39` (`update m39 00` since 0.4.0, which also makes or refreshes area
00's worktree), which the driver sends before every session. Row 12's check of
that compares what git leaves in the checkout when it fetches or moves `HEAD` (`FETCH_HEAD` and
`HEAD`'s reflog: inode, size, change time) before and after session A, besides finding no
housekeeping or update line in its output: before the final review of plan 2 it looked for those
lines alone, which a session that ran no such step could not fail.

Row 12 still cannot prove that no git ran in session A's start: git leaves no mark for a read-only
command (`git status`, `git rev-parse`), so only the commands that write (a fetch, a move of `HEAD`)
are seen, as above. That limit stays (C7, #107).

- **Rows 12/C1 and 1** an `update m39` after session A (whose home planted a `ProxyCommand` in its
  `~/.ssh/config`): `ready`, `update current`, `exit 0`, no mark. Row 9's comparison now takes in
  `~/.ssh/known_hosts` too, since nothing runs ssh in a session's home before `claude`.
- **K2** with the owner's new commit waiting on the server: a `reference-transaction` hook planted
  in the checkout's `.git`, then a `core.sshCommand` in its `.git/config`, each leaving a mark if
  git ran it: the update is refused by the root step, naming it, nothing ran and the checkout stays.
- **K1** both removed: `updated <before> <after>`, the checkout at the owner's commit; the next
  update says `update current`.
- **U1 to U4** the request is `session m39 00 body <bytes>`, then one JSON object (`plan`, when
  there is one, then `rulings`): U1 with rulings, U2 another build's driver user, U3 none, U4 a plan
  and no ruling (its text never in the reply, no receipt posted without `/etc/stub-claude-receipt`).
  R6 and row 13 send their rulings the same way.
- **D7** the update before the first session spends the pending accept request (`config_accepted`
  before `session_started`); the session's log opens with the update's line on the area's worktree
  (0.4.0 plan 3, Task 0), then only the driver's own notes, then the reply, whose first line is
  `ready`.

## Updates, approved plans and base-branch changes (0.3.0 plan 2: K3 to K5, PL0 to PL4, IM, BC)

After the E rows, through the real driver and service as in the R rows (the stand-in `gh` with
area 00's issue #50 and PR #12, the ssh greeting, the driver lingering, a pending accept request).
GitHub's branches, trees, commits, blobs, comparisons and first-parent lines are read from the
bare repository itself (`$F/git/on`; the driver reads it through an ACL), so the owner's commits
there are what GitHub shows; `m39-build` is made from `main` there. m39's config approves the plans
(`plans_by = "owner"`, by the real `add plan`) and is put back at the end.

- **PL0** the owner's plan pushed to `main`; `add plan` writes its SHA-256 and `main`'s commit.
- **K3** the checkout one commit behind, and not clean (so the update cannot fast-forward it):
  with only an untracked unprotected file, the run's start lets it pass and the stop before the
  session (`tamper`) says it is behind and why; with the runbook changed, or a link to
  `/etc/hostname` planted, the run's own tamper check refuses to start (exit 5), naming it and not
  saying the checkout is behind. No session, and every GitHub read answered. Then (C7, #107, after
  PL1) the check after an update: the run starts on a clean checkout, its first session changes
  the runbook there and leaves no receipt (the gate holds the PR), and before the next session the
  update finds nothing to bring in and the tamper check after it stops the run (`tamper`) naming the
  runbook: exit 3, one session.
- **K1, PL1** the update brings in the owner's commit (`checkout_updated`, both commits; the
  session's `HEAD` is `main`'s); the session gets the plan (its stdin's SHA-256 is the body's, the
  plan's paragraph, not marked changed); no receipt: `plan_unread` after the session, no merge, and
  after a second such session the run stops (`no_receipt`); no `base_changed`.
- **PL1b** the stub posts a receipt naming another plan's SHA-256 (a third word in
  `/etc/stub-claude-receipt`): it does not count, `plan_unread` after each session, no merge, the
  run stops after two (`no_receipt`), and `plans.json` does not mark the plan read.
- **PL2** the stub posts the receipt with the plan's SHA-256: merged, `plans.json` marks it read.
- **PL3** a replaced plan with `stop_on_plan_change = false`: `plan_changed` (both hashes), the
  session's plan marked changed and its prompt saying so, the receipt names the new plan, merged.
- **PL4** with `true`: the run stops (`plan_changed`, naming `accept plan`); `accept plan` at a
  terminal shows both hashes, `n` saves nothing, `y` writes `plan_accepted`; the next run merges.
- **K4** a `CLAUDE.md` planted in the area's worktree (`worktrees/m39-area-00`, its branch on the
  server): the run stops (`tamper`) naming it, before the session.
- **IM** `issues_by = "owner"`: no issue, then one by the session account, stop (`issue_missing`)
  naming the title and the author; with the owner's own issue area 00 merges, and the run stops at
  area 01, which has none. Area 00 merges there without a session because of what PL4 left
  (`plans.json` with the third plan read, PR #12 open in the stand-in): a row moved before it that
  removes `plans.json` or changes the plan breaks it.
- **PN1 to PN4** (0.3.0 plan 3, #65, #66; after IM) PR #12's head a real commit of the bare
  repository (`$F/rulings/pr-head`), one commit on `m39-build` that moves the pin of the submodule
  `vendor/x` of `example/Repo.x` (`../Repo.x.git` in `.gitmodules`); before each row `m39-build`
  itself is made to pin it at the old commit, and it is put back after the rows. Repo.x gets an
  `m39-build` branch with commits X0, X1, X2, and another branch with XE (made from X0), and the
  driver's ACL. Area 00 merges without a session, as in IM, through the gate's last checks, the
  stand-in reading both bare repositories. PN1: X1 to X2, merged, `area_built` names the pin from X1
  to X2. Stopped (`submodule_pin`), no merge: PN2 X1 to XE ("is not on" Repo.x's `m39-build`), PN3
  X2 to X0 ("is older than"), PN4 XE to X2 ("is not an ancestor of"). Every read answered.
- **BC** `.github/workflows/test.yml` changed on `main`, not on `m39-build`, before the area's first
  session: with `stop_on_base_change = true` the run stops (`base_changed`), with `false` it says so
  and the session starts; both name the workflow and not the plan's own file.
- **K5** (the final review of plan 2) the owner tightens `CLAUDE.md` on `m39-build`; the area's
  first session records `m39-build`'s newest commit in `sessions.toml` (`integration_at_start`);
  then, as that session could have with a normal push, the area's branch and worktree are made from
  the commit before it. The next run stops before its session (`tamper`), naming both commits and
  the rebase, though the worktree is only behind; every GitHub read answered.

## The add rows (0.3.0: E1 to E10)

After the W rows, `add area`, `add plan` and `add protected` as root at a pseudo-terminal, on m39's
config turned into one whose owner files the issues and writes the plans (with a comment as its last
line and no newline after it), put back at the end. The helper is the real one: the privilege drop,
the run lock in the driver user's runtime folder (lingering on), and `gh` as the driver user, the
stand-in answering two branches, their trees and the plans' blobs from `fake-gh/add/`. "As it was"
is the config byte for byte, `root:root` `0644`, alone in its folder.

- **E1** `add area`: the id added and no other byte; the issue, `add plan` and the runbook named.
- **E2** `add plan`: the entry with the SHA-256 and the commit; GitHub read as the driver user; the
  same plan again unchanged, the file not written; a changed plan replaced, both hashes shown.
- **E3** `add protected`: the pattern added, the file that differs between the branches named;
  `doctor` then reads the config.
- **E4** refused, the config as it was: the answer `n`, no terminal, a link at the plan's path, a
  path protected already, a folder written without its `/`.
- **E5** each command as the driver user and as the build user: `must be run as root` and the command
  to copy.
- **E6** each command while `flock`, as the driver user, holds the run lock (a driver's stand-in).
- **E7** `add area` while a session runs with no driver holding the lock.
- **E8** the helper while the question waits: its uids, gids, groups and (no) capabilities, its
  descriptors (three pipes and the lock's file), its `/proc` files root's (not dumpable) beside
  another process of the driver user's, the lock held; then the command killed (`SIGKILL`): the
  helper ends, the lock is free.
- **E10** (a minute, the wait between two tries) a real `run foreground` in background mode whose
  checks fail for GitHub: in its retry wait `add protected` writes (a pattern that matches no file),
  GitHub is back, and the run refuses to start on the config from before: exit 5, recorded, no session.
  Since plan 2 `run` reads the approved plan at the commit its entry names: the stand-in answers that
  commit (`fake-gh/add/commit-<id>.json`) during this row too.
- **E11 to E13** (0.3.0 plan 3, #89) `add plan` while every `gh` call hangs (`$F/add/slow`: the
  stand-in sleeps): E11 the helper killed alone (`SIGKILL`, by its pid) while its `gh` runs; E12 the
  helper stopped (`SIGSTOP`), so root's 60 s pass and it ends the helper's process group; E13 the
  helper's own limit on one read (12 s) ends the `gh`. After each: no helper, no `gh` and none of
  its children left, the lock free, the config as it was. A frozen spawn (the helper stopped before
  it runs its program) cannot be made from outside the process: `tests/add_helper.rs` has it.
- **E9** after every command above: no helper left and the lock free.

## The root step's journal (0.3.0, #94: J1 to J6; 0.4.0, #130: J7)

- **J1** (after the setup) `init tool` at a terminal exits 0 and writes
  `/etc/systemd/journald@factoryctl.conf` root `0644` with `Storage=persistent`, `MaxFileSec=1day`
  and the stricter of each pair (`SystemMaxUse=32M`, the server's, over the tool's 64;
  `MaxRetentionSec=30day`, the server's, over the tool's 365); its summary says so and it prints the
  commands to run next, which exit 0; the namespace's sockets `socket`, `stdout` and `dev-log` are
  root's `0600` (the package's drop-in); `doctor m39` as root shows `✓ journal socket` and `✓ journal
  settings`; `systemd-analyze --no-pager cat-config systemd/journald.conf` exits 0 and heads each file
  with `# <absolute path>`.
- **J2** a session's root step writes its entry from where it runs: no `unjournaled` line, and
  `journalctl --namespace=factoryctl` gives it, `_UID` 0, `SYSLOG_IDENTIFIER=factoryctl-root`,
  naming the build, the request, the area and the decision. How long the read-back takes: an entry
  sent as the root step sends it, then `--sync` and the search it runs, timed five times inside the
  container (printed; each found).
- **J3** the build user's and the driver user's writes to each of the three sockets are refused
  (permission denied), and a session's too; none is in the journal. The namespace's varlink socket
  `io.systemd.journal` (its own unit's, with its own drop-in, #130) answers root's `Synchronize`,
  and the build user and the driver user cannot connect to it.
- **J4** the namespace's units stopped and its socket file removed; **J5** journald keeping only
  emergencies (`MaxLevelStore=emerg`, a test drop-in), so the entry is never found. In each, with
  `stop_on_write_failure = false` the reply starts with `factoryctl: unjournaled <why>`, then
  `ready`, and the stub runs; with `true` it is `refused journal: …` naming the setting, and the stub
  never runs. The socket started again, and the drop-in removed, a session is journaled again.
- **J6** printed for `reference/systemd-notes.md`: what journald of the namespace says with
  `SystemMaxUse=0`, and its files and their header; then `doctor m39` shows both journal rows `✓`
  again.
- **J7** (#130) the varlink socket is `0600`: as the rows left it, after a restart of the namespace's
  journald, and after `daemon-reload` and another restart, each exit 0. Then the upgrade from 0.3.0
  as docs/08 gives it: the socket made `0666` (as 0.3.0 left it; the `chmod` exits 0 and `stat`
  shows `666`), then `systemctl daemon-reload` and `systemctl restart
  systemd-journald-varlink@factoryctl.socket`, each exit 0: `0600` again.

## 0.4.0 plan 2's rows (row 12's effort, WT, NS)

- **Row 12** (#121) session A's stub runs in area 00's worktree (`cwd`
  `/home/builder/Projects/worktrees/m39-area-00`): the setup makes `m39-build` on the server and
  that worktree with `git worktree add --no-track`, as the update makes it. (#123) The last two words
  of `claude`'s argv, read by the stub's actions from `/proc/$PPID/cmdline`, are `--effort high`
  (the tool config's level, the build's config setting none), and the reply holds the wrapper's line
  `effort high (the server's settings)`.
- **WT** (#121) the setup's worktree's `.git` is the one line `gitdir:
  /home/builder/Projects/m39/.git/worktrees/m39-area-00` (git writes it absolute), which the
  update's shape check passes (the earlier updates answer `update current`, not `worktree-failed`).
  Then, with the worktree removed and its branch deleted, `update m39 00` makes both again: `update
  current`, exit 0, the same `.git` line, on `m39-area-00` at the server's `m39-build`, with no
  upstream in the checkout's `.git/config`.
- **NS** (#114) as R2, with `stop area m39 --after 00` given while area 00's session runs (it says
  `Stop area after 00 set for build m39`): the area merges (`area_built`), and the run ends before
  area 01's first session, `run_ended` `stop_area` with `"after":"00"`, exit 0; the stop file is
  removed.

## 0.3.0 plan 3's other rows (SK, US, LG, TC)

After the P rows, through the real service and driver as in the R rows (the stand-in `gh`, the ssh
greeting, the driver lingering, a pending accept request), everything put back at the end.

- **SK** (#76, #77) with `skills_refused = ["superpowers:brainstorming"]`, the stub's actions run
  the hook command the session's own managed settings name (`/usr/bin/factoryctl guard m39`, through
  `sh -c`, the event on standard input, as Claude Code runs a command hook): `Skill` with the listed
  skill, by its full and its short name, is refused (exit 2) naming the setting; another skill of
  the plugin, `LSP`'s `hover` and `ToolSearch` loading `LSP` (#116) are allowed; `LSP`'s `rename`
  is refused.
- **US** (#82) a session whose stub prints a result line of Claude Code 2.1.330's form with
  figures (`/etc/stub-claude-ending`; the owner's unread ruling holds PR #12, so the session runs):
  `session_ended` carries them, and `status` (and `status --json`) show area 00's tokens and cost,
  its earlier sessions counted as unknown.
- **LG** (#94) the driver user can read `/etc/factoryctl/factoryctl.toml`; logs dated 2020 planted:
  area 99's (no longer listed) is removed at the run's start, area 00's once area 00 merges, area
  01's (listed, not built) is kept, as are area 00's newer logs: two `logs_removed` of one file each.
- **TC** (#94) with the tool config moved away: the root step refuses a session naming the file and
  `init tool`, `run` refuses to start, and `doctor` shows `✗ tool config`; then it is put back.
