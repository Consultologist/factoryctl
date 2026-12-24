# systemd and Linux: facts the session service depends on

Checked on 2026-11-21 against the systemd 257 man pages
(`https://www.freedesktop.org/software/systemd/man/257/`) and the Linux man-pages at man7.org. The
owner's laptop runs systemd 257 (Debian 13); the server runs Ubuntu 26.04, whose systemd version
should be checked when the service is built. "To test" means the docs do not settle it.

| Fact | Result | Source |
|---|---|---|
| `Accept=yes` needs a template service (`foo@.service`), and spawns one instance per connection | confirmed (instance names are not documented: do not depend on them) | [systemd.socket](https://www.freedesktop.org/software/systemd/man/257/systemd.socket.html) |
| `CollectMode=inactive-or-failed` is recommended for these instances; `MaxConnections=` defaults to 64 | confirmed | [systemd.socket](https://www.freedesktop.org/software/systemd/man/257/systemd.socket.html) |
| `SocketUser=`, `SocketGroup=` own an AF_UNIX socket file; `SocketMode=` sets its mode, **default `0666`** | confirmed | [systemd.socket](https://www.freedesktop.org/software/systemd/man/257/systemd.socket.html) |
| `StandardInput=socket` connects the socket to standard input (needs `Accept=yes`); `StandardOutput=`/`StandardError=` take `socket` too | confirmed for input; the others listed | [systemd.exec](https://www.freedesktop.org/software/systemd/man/257/systemd.exec.html) |
| When the main process exits, the unit stops, and with `KillMode=control-group` (the default) every remaining process in its cgroup is killed (SIGTERM, then SIGKILL) | confirmed from three passages together | [systemd.service](https://www.freedesktop.org/software/systemd/man/257/systemd.service.html), [systemd.kill](https://www.freedesktop.org/software/systemd/man/257/systemd.kill.html) |
| An unprivileged process cannot leave its cgroup | not in these pages; tested (below): refused | |
| A `User=` service gets `$USER`, and `$HOME`, `$LOGNAME`, `$SHELL`; `PATH` is fixed at `/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin` | confirmed | [systemd.exec](https://www.freedesktop.org/software/systemd/man/257/systemd.exec.html) |
| A user manager (`user@UID.service`) is started by a login session (pam_systemd) or lingering; a `User=` service is not documented to start one | confirmed; tested (below): it does not, and `systemd-run --user` fails | [pam_systemd](https://www.freedesktop.org/software/systemd/man/257/pam_systemd.html), [loginctl](https://www.freedesktop.org/software/systemd/man/257/loginctl.html) |
| `ProtectSystem=strict` makes the whole file system read-only, `/home` included, except `/dev`, `/proc`, `/sys`; `ReadWritePaths=` reopens paths | confirmed | [systemd.exec](https://www.freedesktop.org/software/systemd/man/257/systemd.exec.html) |
| `PrivateTmp=` gives a private `/tmp` and `/var/tmp`; `NoNewPrivileges=` stops a process and its children gaining privileges through `execve()` | confirmed | [systemd.exec](https://www.freedesktop.org/software/systemd/man/257/systemd.exec.html) |
| A system service without `User=` runs as root | confirmed | [systemd.exec](https://www.freedesktop.org/software/systemd/man/257/systemd.exec.html) |
| The `+` prefix on `ExecStartPre=` runs that command with full privileges: `User=`, `Group=`, `CapabilityBoundingSet=` and file-system namespacing (`PrivateDevices=`, `PrivateTmp=`) are not applied to it, but still apply to the other lines; cgroup-wide options (`DevicePolicy=`) still apply | confirmed; tested (below): the `+` step also wrote under `/var/lib`, so `ProtectSystem=` did not apply to it | [systemd.service](https://www.freedesktop.org/software/systemd/man/257/systemd.service.html) |
| With a default ACL, a new file's ACL is capped by its create mode; the mask follows the group bits, so a `0600` file (or `chmod 600`) gives a named user nothing | confirmed, and tested on the laptop (`user:nobody:r-x  #effective:---`) | [acl(5)](https://man7.org/linux/man-pages/man5/acl.5.html) |
| `setfacl` `X`: execute only for directories or files already executable | confirmed | [setfacl(1)](https://man7.org/linux/man-pages/man1/setfacl.1.html) |

Seen on the owner's laptop (Claude Code 2.1.330): `~/.claude.json` and `~/.claude/.credentials.json`
are `0600`; `~/.claude/plugins/` and `~/.claude/projects/` are `700`; most other files are `664`
(umask `0002`). So an ACL cannot give another user read access to Claude Code's configuration.

## Tested in a container, 2026-11-21

An Ubuntu 26.04.1 container (`ubuntu:26.04`) running systemd **259** (259.9-0ubuntu0.1, the version
Ubuntu 26.04 ships), privileged, with its own cgroup namespace, on the owner's laptop. Users
`builder` and `driver`, `driver` in `factoryctl-drivers`; the socket and service units exactly as
`docs/07-build-server.md` gives them, for a build `probe`; a shell stand-in for `factoryctl
session` that reported what it could see and do.

| Test | Result |
|---|---|
| socket file | `srw-rw---- root factoryctl-drivers` |
| `builder` connects | `Permission denied` |
| `driver` connects, with `DRIVER_TOKEN` in its environment | session runs as `builder` (uid 1001); `DRIVER_TOKEN` absent; `HOME=/home/builder`, `USER`, `LOGNAME`, `SHELL=/bin/bash`; `PATH` as the unit sets it |
| `ExecStartPre=+` step | ran as root (uid 0); read `builder`'s `0600` file; wrote under `/var/lib/factoryctl/`; saw the real `/tmp` (the session had a private one) |
| sandbox, in the session | `/etc` and `/usr/local` not writable; `/home/builder` writable; `/var/lib/factoryctl/` not writable |
| session moves itself to the root cgroup or `user.slice` | `Permission denied` both |
| `systemd-run --user` in the session | failed; `user@1001.service` inactive |
| `nohup`, `setsid` and double-forked `sleep`s left by the session | all three gone after it ended; no instance left (`CollectMode=inactive-or-failed`) |
| root step exits 3 | its output reached the driver, then the connection closed; the session did not start; journal: "Control process exited, code=exited, status=3" |

Instances were named like `factoryctl-session-probe@0-1-202_93657-1002.service`; do not depend on
the form. Not tested here: .NET, Playwright, Claude Code and git under the sandbox.


## Tested 2026-11-24: the real session service

The real `factoryctl` (release build of commit `aeba95d`, branch `plan-3b-session-service`) as the
session service, with the socket and service units it renders (`src/units.rs`), installed as
`factoryctl-session-m39.socket` and `factoryctl-session-m39@.service` (docs/07's names). An Ubuntu
26.04.1 LTS container (`ubuntu:26.04`, image `sha256:d66b366dac61…`) running systemd **259**
(259.9-0ubuntu0.1), git **2.53.0**, socat 1.8.1.1, privileged, with its own cgroup namespace, under
Docker 29.10.0 on the owner's laptop. Users `builder` (uid 1001) and `driver` (uid 1002, in
`factoryctl-drivers`); a root-owned config for build `m39`; a stub `claude` in `~builder/.local/bin`
that prints two stream-json lines, leaves a `setsid sleep` behind and exits with a chosen code.
Connections by `socat` sending `session m39 00`; accept requests by `factoryctl accept config m39`
as `driver`. The test is `tests/container/run.sh`; two runs, 35 of 35 rows passed in each.

| Row | Observed (the lines the client received) |
|---|---|
| socket file | `srw-rw---- root factoryctl-drivers` |
| `builder` connects | `connect(…): Permission denied` |
| `driver` connects, no baseline | ``factoryctl: refused no baseline: run `factoryctl accept config m39` ``, then `factoryctl: exit -1`; the stub did not run |
| `accept config`, then a connection | `factoryctl: accepted <the request's nonce> first baseline`, then the session; `/var/lib/factoryctl/m39/baseline.json` root `0600`, its folder root `0700` |
| the same accept request left in place, then a connection | `factoryctl: refused this accept request was already used: remove it and run factoryctl accept config m39 again`; the stub did not run |
| a connection, nothing changed | `factoryctl: ready`; two housekeeping lines (the checkout has no remote, so the fetch fails); the stub's two lines, the first showing uid 1001, user `builder`, folder `/home/builder/Projects/m39`; then `factoryctl: exit 0`, the only exit line |
| the same, with a drop-in setting `ExecStopPost=` empty | `factoryctl: ready` … the stub's lines, and **no** exit line: the `exit` line comes from `ExecStopPost=+`, and it reaches the socket |
| the stub exits 7 | `factoryctl: ready` … then `factoryctl: exit 7` |
| after each session (the stub left a `setsid sleep`) | no process of `builder` (`pgrep -u builder` empty); no instance of the service left |
| `builder` edits `~/.claude/settings.json` | `factoryctl: refused the build user's configuration changed since it was accepted (…), 1 paths: ~/.claude/settings.json (changed)`; the stub did not run |
| `CLAUDE.md` in the checkout's parent | `factoryctl: refused Claude Code instruction files above the checkout or the worktrees folder, which a build never uses: /home/builder/Projects/CLAUDE.md` |
| `ANTHROPIC_API_KEY` set in a drop-in | `factoryctl: refused ANTHROPIC_API_KEY is set in the session service's environment: …` |
| a link `~/.claude/rules/x -> /etc/shadow` | `factoryctl: refused cannot check the build user's configuration: home/.claude/rules/x: a link in the build user's configuration may point only within home/.claude/rules`; nothing of the target in the line |
| a link `~/.claude/rules/a -> b`, `b` a file there | refused as a change (`~/.claude/rules/a (added), ~/.claude/rules/b (added)`), then after an accept `factoryctl: accepted <nonce> ~/.claude/rules/a (added), ~/.claude/rules/b (added)`, then `factoryctl: ready` |
| `builder` runs `git worktree add -q ../worktrees/area-00 -b area-00` | the next connection: `factoryctl: ready` |
| a connection that sends nothing | `factoryctl: ready` (the root step), then after 30 s `factoryctl: refused cannot read the request: no whole request line within 30 s`, then `factoryctl: exit 1`; the stub did not run (the client's reply ended 33 to 34 s after it connected) |

Also seen:

- **On a refusal by the root step, the exit line is `factoryctl: exit -1`, not `exit 3`.**
  `ExecStopPost=+` still runs after a failed `ExecStartPre=`, and its environment then holds
  `SERVICE_RESULT=exit-code` and no `EXIT_CODE` or `EXIT_STATUS` (the main process never ran); after
  a session that exited 0 it held `EXIT_CODE=exited`, `EXIT_STATUS=0`, `SERVICE_RESULT=success`
  (printed by a drop-in's `ExecStopPost=+/bin/sh -c "env …"`). The driver reads the reply by its
  first line, so a refusal stays a refusal.
- **After a refusal by the root step, the client's read ends with `Connection reset by peer`,**
  after it has received both lines (every refusal row, in both runs). The request line the client
  sent was never read by anyone, and the connection was closed with it unread. The driver's reader
  (`src/session.rs`) keeps the first line's refusal and notes the read error in the session log.
- The checkout's `.git/config` from `git init` (git 2.53.0) holds `core.repositoryformatversion`,
  `core.filemode`, `core.bare`, `core.logallrefupdates`: all on factoryctl's allow list. `git
  worktree add` wrote `.git/worktrees/area-00/` with `HEAD`, `ORIG_HEAD`, `commondir`, `gitdir`,
  `index`, `logs/`, `refs/` and no `config.worktree`, and the worktree's `.git` file `gitdir:
  /home/builder/Projects/m39/.git/worktrees/area-00`.
- With no `origin` remote, housekeeping printed `housekeeping: git fetch --prune origin failed (exit
  128): and the repository exists.`: the last line of git's two-line message, which does not say
  what failed.
- Instance names were like `factoryctl-session-m39@0-7-119_41236-1002.service`, as on 2026-11-21.

**Correction, 2026-11-24 (later the same day).** Some sentences above are corrected here; the
section above is left as it was written.

- *"two runs, 35 of 35 rows passed in each"* was true of commit `aeba95d`. After `5fecbec`,
  `ed6e8b1`, `fe6dd8a` and `55933ee` changed what is checked, the test was re-run at `55d4b57`, with
  the same Ubuntu 26.04.1, systemd 259 (259.9-0ubuntu0.1) and git 2.53.0: **42 of 42** rows passed.
- The row for the link to `/etc/shadow` showed `home/.claude/rules/x` and `home/.claude/rules`.
  Since `ed6e8b1` and `55933ee`, the run at `55d4b57` shows `factoryctl: refused cannot check the
  build user's configuration: ~/.claude/rules/x: a link in the build user's configuration may point
  only within ~/.claude/rules`.
- *"The driver's reader … notes the read error in the session log"* was read from the code, not
  observed: the container's client was socat, not the driver. Since `5fecbec`, the driver does not
  note a read error that follows a first line that refused, and the reply stays a refusal. This is
  checked by `tests/session.rs` `reset_after_refusal_not_noted`, on a real Unix socket closed with
  the request unread. The container does not check it, because socat still prints its own `Connection
  reset by peer`.
- *"the last line of git's two-line message"*: git's message has four lines (with a blank line
  between them), not two. Since `fe6dd8a`, the run at `55d4b57` shows the whole message: `housekeeping:
  git fetch --prune origin failed (exit 128): fatal: 'origin' does not appear to be a git repository
  / fatal: Could not read from remote repository. / Please make sure you have the correct access
  rights / and the repository exists.`
- The environment `ExecStopPost=+` sees was printed by hand at first. It is now a row of `run.sh`,
  and at `55d4b57` it gave `SERVICE_RESULT=exit-code` alone after a refusal, and `EXIT_CODE=exited
  EXIT_STATUS=0 SERVICE_RESULT=success` after a session that exited 0. Also new at `55d4b57`: an
  accepted link retargeted to another file in its item (`a -> c`) is refused, naming `~/.claude/rules/a
  (changed)`; a connection that sends nothing ends 30.2 s after it was made, timed inside the container.

2026-11-24, after the final review's fix wave (at the commit that adds these rows): `tests/container/run.sh`
gave **46 passed, 0 failed** (42 before, plus four new rows). New: a worktree whose `.git` names its
admin dir through `/proc/self/cwd`, with a git dir planted inside the worktree whose config sets
`core.fsmonitor`, is refused with `factoryctl: refused cannot check the build user's configuration:
worktree:area-01/.git: it must hold exactly the line `gitdir: /home/builder/Projects/m39/.git/worktrees/area-01`,
as git worktree add writes it`, then `factoryctl: exit -1`; no session ran and nothing planted ran;
once the worktree was removed and pruned the next connection was `ready`. The other 42 rows
unchanged (the already-used row matches on its prefix, the new wording after it).

## Tested 2026-11-24: the per-session home (plan 3c)

`tests/container/home-probe.sh`, standalone (no factoryctl code): `tests/container/Dockerfile` built
with placeholder files in place of factoryctl's binary, config and units, in an Ubuntu 26.04.1 LTS
container (`ubuntu:26.04`, image id (local) `sha256:d66b366dac61b575bee2aef07e9c26e8070096fbe84a3d4d3eb0da069b5d76db`)
running systemd **259** (259.9-0ubuntu0.1), privileged, with its own cgroup namespace, under Docker
29.10.0 on a laptop. User `builder` (uid 1001, gid 1002). A hand-written socket-activated unit,
connected to with `socat`, twice per run:

```ini
# home-probe.socket
[Socket]
ListenStream=/run/home-probe.sock
Accept=yes
SocketMode=0600

# home-probe@.service
[Unit]
CollectMode=inactive-or-failed

[Service]
User=builder
StandardInput=socket
StandardOutput=socket
StandardError=socket
Environment=PATH=/usr/local/bin:/usr/bin
TemporaryFileSystem=/home/builder:mode=0700,uid=1001,gid=1002
BindPaths=/home/builder/Projects
BindReadOnlyPaths=/opt/probe-ro:/home/builder/.cache/ro
LoadCredential=probe-token:/etc/factoryctl/credentials/m39/claude-token
LoadCredential=ssh:/etc/factoryctl/credentials/m39/ssh
ProtectSystem=strict
ReadWritePaths=/home/builder/Projects
PrivateTmp=yes
NoNewPrivileges=yes
ExecStartPre=+/usr/local/libexec/probe-pre
ExecStart=/usr/local/libexec/probe-session
```

Then one `Type=oneshot` unit per file-system setting (`User=builder`, the setting, an
`ExecStartPre=+` step reporting what it saw, `ExecStart=/bin/true`). Three runs, two just before commit `20694ba`
(which then changed one row's label only) and one at it: **17 of 17** rows passed in each. A first version of the probe,
which expected the root step to see the real home, failed that row in two runs; the row was
restated as row 6 below.

| Row | Observed |
|---|---|
| the session's home | a tmpfs (`rw,nosuid,nodev … mode=700,uid=1001,gid=1002`), `builder:builder 700`, holding only `.cache` and `Projects` (the mount points systemd made), `.cache` holding only `ro`. The `TemporaryFileSystem=` options `mode=`, `uid=`, `gid=` worked as written |
| `~/Projects` (`BindPaths=`) | the real folder (`builder:builder 755`, holding `m39`), writable; a file written there was on the host afterwards, and seen by the next session |
| elsewhere in the home | `~/probe-elsewhere` and `~/.local/probe-elsewhere`, written by the session, were not on the host afterwards and were absent in the next session |
| `~/.cache/ro` (`BindReadOnlyPaths=`) | its source `/opt/probe-ro` owned by `builder` (a write to it by `builder` outside the unit succeeded); in the session readable, and creating a file and appending to one both refused with `Read-only file system`; its mount options `ro,nosuid,relatime` |
| `LoadCredential=` of a file | `$CREDENTIALS_DIRECTORY/probe-token` (`/run/credentials/<instance>.service/`) held the file (same sha256) |
| `LoadCredential=` of a **folder** | **loads every file in it**, each as a credential named `<id>_<file name>`: `LoadCredential=ssh:…/ssh` gave `ssh_example-one` and `ssh_example-two` (same sha256 as the sources) |
| the credential files | each owned by root, mode `0440`; the session (uid 1001) read every one of them (it computed their hashes) |
| `/etc/factoryctl/credentials` (root `0700`, files `0600`) from the session | `ls`: `Permission denied`; reading the file: refused |
| `claude` | `PATH=/usr/local/bin:/usr/bin`; `command -v claude` is `/usr/local/bin/claude`, `root:root 755`; it ran as uid 1001 (the Dockerfile's other stub, in the real `~/.local/bin`, was hidden by the tmpfs) |
| **row 6: the root step (`ExecStartPre=+`)** | uid 0; it sees **the session's mount view**, not the real home: `/home/builder` is the tmpfs, holding `.cache` and `Projects`, with the mounts `/home/builder`, `/home/builder/.cache/ro`, `/home/builder/Projects`. A bound folder is the host's own: `~/Projects` and `~/Projects/m39` had the same `stat -c '%d:%i'` in the root step as on the host (`75:6292781`, `75:6292782`). It wrote files under `/var/lib/factoryctl/` and `/etc/factoryctl/templates/`, which were on the host afterwards. The real home was listed by it as `/proc/1/root/home/builder` |
| `TemporaryFileSystem=/srv/tfs`, a `+` step | **applied**: it saw an empty tmpfs at `/srv/tfs` (the host's folder holds a file) |
| `BindPaths=/opt/bind-src:/srv/bind`, a `+` step | **applied**: it saw the bound folder's file at `/srv/bind` |
| `BindReadOnlyPaths=/opt/side-ro:/srv/robind`, a `+` step | **applied**: it saw the bound folder's file at `/srv/robind` |
| `PrivateTmp=yes`, a `+` step | not applied: it saw the host's `/tmp` |
| `ProtectSystem=strict`, a `+` step | not applied: it wrote under `/var/lib` and `/etc` |
| `ProtectHome=tmpfs`, a `+` step | not applied: it saw the real `/home/builder` |

**systemd 259's manual does not describe this for `+`.** `systemd.service(5)` (259) says that with
`+`, "the various file system namespacing options (such as `PrivateDevices=`, `PrivateTmp=`) are not
applied to the invoked command line". Here `PrivateTmp=`, `ProtectSystem=` and `ProtectHome=` were
not applied to the `+` step, but **`TemporaryFileSystem=`, `BindPaths=` and `BindReadOnlyPaths=`
were**: it saw those mounts. This corrects the "confirmed" in the first table above, and the root
step "without … file-system namespacing" in `docs/07-build-server.md`: both hold for `PrivateTmp=`,
`ProtectSystem=` and `ProtectHome=`, not for these three. (docs/07 is to be corrected in a later task
of plan 3c.)

*To verify (plan 3c, later task):* that the root step needs nothing from the real home beyond what
the session's mount view shows it; and that one `LoadCredential=` line per file, with the plan's own
ids, rather than the folder form, works as the unit renders it.

## Tested 2026-11-24: the per-session home under systemd, end to end (plan 3c)

`tests/container/run.sh` at commit `83c6f88` (branch `plan-3c-session-home`; the release binary
built from `1667801`, the code under test): the real `factoryctl` as the session service, with the
units it renders, in an Ubuntu 26.04.1 LTS container (`ubuntu:26.04`, image (local)
`sha256:d66b366dac61…`) running systemd **259** (259.9-0ubuntu0.1), with git **2.53.0**, GnuPG
**2.4.8**, OpenSSH **10.2p1** (Ubuntu-2ubuntu3.8), gh **2.46.0** (Ubuntu 2.46.0-4), privileged,
with its own cgroup namespace and **no network** (`--network none`), under Docker 29.10.0 on a
laptop. Users `builder` (1001:1002), `driver` (in `factoryctl-drivers`) and `git` (an ssh server on
`localhost` standing in for GitHub, with two bare repositories). Set up by hand, as plan 4 will:

- the template `/etc/factoryctl/templates/m39/` (root's, `0755`/`0644`): `.claude/settings.json`,
  `.claude/rules/house.md`, `.claude.json`, `.gitconfig` (identity, `user.signingkey`,
  `commit.gpgsign = true`), `.ssh/config` (the host aliases `github-m39` and `github-Repo.x`, to
  `git@localhost`, `IdentityFile ~/.ssh/<alias>`) and `.ssh/known_hosts` (the server's ed25519 key);
- the credentials `/etc/factoryctl/credentials/m39/` (root `0700`, files `0600`): placeholder
  `claude-token` and `gh-token`, two ed25519 deploy keys `ssh/github-m39` and `ssh/github-Repo.x`,
  and an unprotected, armoured `signing-key`, all made in the container;
- `binds = ["~/Projects"]`; `read_only_binds`: `~/ms-playwright` from `/opt/ms-playwright` and
  `~/.cache/nuget-prefilled` from `/var/cache/factoryctl/m39/nuget` (the pre-filled cache), both
  root's;
- `~/Projects/m39` (the checkout) and `~/Projects/Repo.x` (a second repository), cloned by
  `builder` over ssh as `git@github-m39:example/m39.git` and `git@github-Repo.x:example/Repo.x.git`;
- the units rendered with the credential ids `claude-token`, `gh-token`, `signing-key`,
  `ssh-github-m39`, `ssh-github-Repo.x`;
- a stub `claude` at `/usr/local/bin/claude`, root `0755`, a compiled ELF program
  (`tests/container/claude-stub.rs`), which runs a root-written script of actions with
  `/usr/bin/sh` as the session (as Claude Code's Bash tool would);
- the real home holding a `.gitconfig`, a `.claude/settings.json` and a planted `claude` and `git`
  in `~/.local/bin`.

**Counts.** Four runs while the test was written (the first three found the test's own mistakes,
below); the last, at `83c6f88`: **105 passed, 2 failed**. Both failures are findings about the code
(below), not the test. `tests/container/home-probe.sh`, re-run on the changed `Dockerfile`: 17 of 17.

The unit as rendered (the `[Service]` lines 3c adds):

```ini
TemporaryFileSystem=/home/builder:mode=0700,uid=1001,gid=1002
BindPaths=/home/builder/Projects
BindReadOnlyPaths=/var/cache/factoryctl/m39/nuget:/home/builder/.cache/nuget-prefilled
BindReadOnlyPaths=/opt/ms-playwright:/home/builder/ms-playwright
LoadCredential=claude-token:/etc/factoryctl/credentials/m39/claude-token
LoadCredential=gh-token:/etc/factoryctl/credentials/m39/gh-token
LoadCredential=signing-key:/etc/factoryctl/credentials/m39/signing-key
LoadCredential=ssh-github-m39:/etc/factoryctl/credentials/m39/ssh/github-m39
LoadCredential=ssh-github-Repo.x:/etc/factoryctl/credentials/m39/ssh/github-Repo.x
# only the binds are writable
ReadWritePaths=/home/builder/Projects
```

| Row (the spec's) | Observed |
|---|---|
| 1. nothing survives outside the persistent folders | a session wrote `~/.bashrc`, `~/.local/bin/{git,claude,ssh,gh}`, a `ProxyCommand` into `~/.ssh/config`, `~/.gnupg/gpg.conf` and `{"hooks":…}` into `~/.claude/settings.json`; the next session was `ready`, none of them was there, `~/.ssh/config` and `~/.claude/settings.json` were the template's again (same sha256), and housekeeping's fetch did not go through the planted `ProxyCommand`. **The package into the writable cache could not be written: FAIL, finding 1** |
| 2. the work survives | a signed commit in the new worktree `~/Projects/worktrees/area-00` and `~/Projects/Repo.x/notes.txt`, both seen by the next session |
| 3. a hook planted in the second repository | `factoryctl: refused the build user's configuration changed since it was accepted (…), 1 paths: repo:Projects/Repo.x/.git/hooks/post-checkout (added)`; no session; removed, the next was `ready` |
| 4. stage → edit → accept → session | **with the build user's home as `useradd` made it (`0750`), `accept config` refused the staged copy: FAIL, finding 2.** With the home made `0755` to test the rest: `stage config` made `home-next` (driver `0700`); `accept config` at a pseudo-terminal showed the difference and asked `Accept these changes? [y/N]`; `y` wrote `nonce …` and `staged <64 hex>`; the next session: `factoryctl: accepted <nonce> ~/.claude/settings.json (changed)`, the session had the new setting, the template's file root `0644` with it; then `ready`. A staged copy edited after the `y`: `factoryctl: refused the staged copy changed after accept config: run factoryctl accept config m39 again`, no session, the template as it was |
| 5. a direct root edit | `factoryctl: refused the build user's configuration changed … 1 paths: ~/.claude/settings.json (changed)`; `accept config` with no staged copy (no terminal needed), then `factoryctl: accepted <nonce> ~/.claude/settings.json (changed)`, and the session had root's setting |
| 6. secret-looking file; something at a mount point | the staged `~/.ssh/id_ed25519` (a placeholder PEM header): `accept config` exit 1, `… ~/.ssh/id_ed25519: looks like a secret (a private key, a stored git, gh or Claude Code login), which the template must never hold`, its content not shown, no request written. A staged `Projects/x`: exit 1, `the template holds something at the mount point of the bind /home/builder/Projects: …/home-next/Projects`. Root's `ms-playwright/x` in the template: `factoryctl: refused cannot check the build user's configuration: the template holds something at the mount point of the bind /home/builder/ms-playwright: /etc/factoryctl/templates/m39/ms-playwright`; removed, `ready` |
| 7. credentials | `CLAUDE_CODE_OAUTH_TOKEN` and `GH_TOKEN` in `claude`'s environment, equal (by sha256) to the credential files trimmed; `~/.ssh/github-m39` and `~/.ssh/github-Repo.x` builder `0600`, equal to the sources; `~/.ssh` and `~/.gnupg` builder `0700`; no line of a token, a deploy key or the signing key in the template, the driver's state folder (the event log included) or any reply |
| 8. a planted `git` or `claude` | never run: no mark from the session's `~/.local/bin/*`, the planted `ssh` config, the hook, or the real home's `~/.local/bin/{claude,git}` |
| 9. root step and session see the same content | a second `ExecStartPre=+` (after the root step) and the session hashed the template's files and each repository's `.git/config` and `hooks/*`: equal, except `~/.ssh/known_hosts` (below) |
| 10. the mounts | home `tmpfs`, `builder:builder 700`; `~/Projects` `rw`, writable; `~/ms-playwright` and `~/.cache/nuget-prefilled` `ro,nosuid,relatime`, readable, writes refused with `Read-only file system`; `/etc/factoryctl/credentials`: `Permission denied` |
| 11. a format-1 baseline | `factoryctl: refused cannot check the build user's configuration: the baseline was recorded before plan 3c: run factoryctl stage config m39 and factoryctl accept config m39` (the exact message, after the usual prefix) |
| 12. 3b's rows | all pass, adjusted: the configuration changes are made in the template by root; the links (`/etc/shadow`, `a -> b`, retargeted) are the template's (`~/.claude/rules/x: a link in the template may point only within …`; `accepted <nonce> ~/.claude/rules/a (added), ~/.claude/rules/b (added)`, the session's copy holding the link `a -> b`); housekeeping's fetch now succeeds over ssh, so no housekeeping line, and a commit pushed to the server was fast-forwarded into the checkout. The `/proc/self/cwd` worktree is still refused and nothing planted runs, but the reason is now the repository search's, not 3b's: `…/worktrees/area-01/home/builder/Projects/m39/.git/worktrees/area-01: a worktree admin folder without a regular-file commondir, which git would use as a git dir of its own, hooks included` |
| 13. a real `claude` | **to verify**: the owner's, `FACTORYCTL_REAL_TOKEN=<path> tests/container/run.sh` (README) |

Items left by earlier tasks:

- **(C1) A real clone passes the allow list.** `git clone` over ssh wrote `.git/config` with
  `core.repositoryformatversion`, `core.filemode`, `core.bare`, `core.logallrefupdates`,
  `remote.origin.url` (`git@github-m39:example/m39.git`), `remote.origin.fetch`,
  `branch.main.remote`, `branch.main.merge`: all allowed; the first accept and every session after it
  passed.
- **(C2) Tools.** In `ubuntu:26.04` `/usr`, `/usr/local`, `/usr/local/bin`, `/usr/bin` are
  `root:root 0755`; `/usr/bin/sh` is a root-owned link to `dash`. The checks passed for `claude`,
  `git`, `ssh`, `gh`, `gpg` and `sh` on every session.
- **(C3) Ids with capitals and dots.** `LoadCredential=ssh-github-Repo.x:…` loaded (no warning in
  the journal: the only warnings were `Failed with result 'exit-code'` for the refusals); the
  wrapper placed it at `~/.ssh/github-Repo.x`, and `git fetch` in `~/Projects/Repo.x` through the
  alias `github-Repo.x` worked.
- **(C4) gpg.** GnuPG 2.4.8. The unprotected signing key imported unattended (`gpg --batch
  --import`, by the wrapper); a commit with `commit.gpgsign = true` from the template was signed,
  `%G?` `U` (good signature, unknown trust: the key is not certified, as expected of an imported
  key), `git verify-commit` `Good signature`. **gpg-agent was left running** after the import and
  after the commit; when the session ended no process of `builder` was left (the unit's end killed
  it). The import did not hang the wrapper.
- **(C5) Search time.** The root step run by hand as root (outside the unit, over the same real
  folders): 0.01 s with `~/Projects` holding the two repositories; **0.31–0.32 s** (three runs)
  with a `node_modules` of 100,000 entries (10,000 folders of 9 files) beside them, `~/Projects`
  then 100,155 entries; `ready` each time. A whole session with it: 0.74 s at the client.

Also seen:

- **ssh writes `~/.ssh/known_hosts`.** With the template's one ed25519 line, OpenSSH 10.2's
  `UpdateHostKeys` added the server's `ssh-rsa` and `ecdsa-sha2-nistp256` keys on the first
  connection (housekeeping's fetch, before `claude`). The session's copy is writable and vanishes,
  so this is harmless, and it is one more file a read-only template would break (approach 2).
- **`doctor` over the socket** (no network, placeholder tokens): `✗ claude login` (the stub says
  not logged in), **`✓ gh login`**, `✓ signing`, `✗ deploy key example/m39` (the stand-in server's
  `git-shell` greets nobody as GitHub does). See finding 3 on `gh`.
- The format-1 refusal, and every refusal by the root step, still ends the client's read with
  `Connection reset by peer`, as in 3b.

**Findings (the code or the design disagrees with the real system):**

1. **A read-only bind under `~/.cache` makes `~/.cache` root's.** systemd creates the folders on
   the way to a `BindReadOnlyPaths=` target in the tmpfs home as `root:root 0755`. With
   `~/.cache/nuget-prefilled` bound, the session could not create `~/.cache/pkgs`
   (`mkdir: Permission denied`), so no tool can write its cache under `~/.cache` (pip, Playwright's
   default, and others). The config allows `~/.cache/` as the one dot folder for read-only
   targets (`home.read_only_binds`), and the design's writable per-session cache (spec, "Package
   caches") and its anti-goal ("a tool a session needs fails because something it writes to is
   read-only") meet here. The wrapper's `fill_home` keeps the folders on the way as the home has
   them (root's).
2. **`accept config` with a staged copy needs the driver user to read the build user's home.**
   It runs the root step's instruction-file check (`instruction_files_with`) as the driver user,
   which walks `/home/builder/Projects/m39` and `…/worktrees`; with the home as `useradd` makes it
   on Ubuntu 26.04 (`0750`) every one of those is `Permission denied (os error 13)`, and the staged
   copy is refused. Without a staged copy (`nonce` only) it works, as in 3b.
3. **`gh auth status` exits 0 with an invalid token** (gh 2.46.0, Ubuntu 26.04's): with
   `GH_TOKEN=placeholder-gh-token` and no network it printed `X Failed to log in to github.com using
   token (GH_TOKEN)` and `The token in GH_TOKEN is invalid.`, and exited 0. `doctor`'s pass rule for
   `gh login` (exit 0) passed it.

*To verify:* row 13 (a real `claude` with a long-lived token: one session, and `doctor`'s
`claude login` rule, `loggedIn` and `authMethod claude.ai`) is the owner's to run. Mistakes in the
test itself, corrected while writing it and not counted above: row 9 first hashed the session's
`known_hosts` after ssh had written it; 3b's `/proc/self/cwd` row matched 3b's reason, which now
differs (row 12).

**Correction, 2026-11-24 (later the same day), after the three findings above were fixed.** The
section above is left as it was written.

- **Finding 1** (`298c8d9`): every `home.binds` folder and every `home.read_only_binds` target must
  now be a folder directly in the home, not starting with `.`; the earlier allowance for
  `~/.cache/…` targets is gone. The container no longer binds the pre-filled cache: the template's
  `.nuget/NuGet/NuGet.Config` names `/var/cache/factoryctl/m39/nuget` as a fallback folder (the
  setting's real name is still *to verify*), which the session read in place (`pre-filled package`)
  and could not write (`Read-only file system`, from `ProtectSystem=strict`). `~/.cache` is no
  longer made by systemd; the session created `~/.cache/pkgs/…` (`write-cache ok`), and it did not
  survive into the next session.
- **Finding 2** (`4ec904c`): `accept config` as the driver user, with the build user's home as
  `useradd` made it (`builder:builder 750`), now accepts the staged copy, printing before the
  differences `/home/builder/Projects: not readable by the driver user; checked by the root step at
  install` (and the same for `/home/builder/Projects/m39` and `/home/builder/Projects/worktrees`);
  the template's levels are still checked. No change of the home's mode was needed: rows 4 and 6
  ran with it at `0750`.
- **Finding 3** (`64c39a9`): `doctor`'s `gh login` check runs `gh api user --jq .login` and passes
  only on exit 0 with a non-empty login. In the container (no network, a placeholder token) it is
  now `✗ gh login: …`. That a valid machine-account token passes is *to verify* on the server.
- Re-run at `3c09b2a`: `tests/container/run.sh` **109 passed, 0 failed** (the two
  failing rows now pass; new rows: the home at `0750`, the skipped-folder note, the pre-filled cache
  through `NuGet.Config`, `gh login` failing); `tests/container/home-probe.sh` 17 of 17. Everything
  else as above (the root step 0.31–0.32 s with 100,000 entries; gpg-agent killed at the unit's
  end).

**Marked 2026-11-24 (final review of plan 3c).** Three statements in the section above are
inference, not observation, and are *to verify*: that pip, Playwright's default and other tools
write their caches under `~/.cache` (finding 1's "(pip, Playwright's default, and others)": only
`mkdir ~/.cache/pkgs` was tried); that the `Read-only file system` the session got on the pre-filled
NuGet folder comes from `ProtectSystem=strict` (only the error was seen, not which setting made it);
and that it was OpenSSH's `UpdateHostKeys` that added the two keys to `~/.ssh/known_hosts` (the
added keys were seen, not the mechanism). The correction paragraph's re-run used the binary
`run.sh` built from the tree at `3c09b2a`, whose `src/` is that of `64c39a9`.
- Re-run 2026-11-24 after the final review's fix wave, with the binary `run.sh` built from the
  tree at `e8519fa` plus the new rows: `tests/container/run.sh` **118 passed, 0 failed** (new rows in
  row 6: a template link into `~/Projects` refused, by the root step and by `accept config`; a
  staged file holding an `sk-ant-` placeholder token refused, never printed; a staged accept
  refused while a hook is planted in `~/Projects/Repo.x`, naming it; and the `/proc/self/cwd`
  row's pattern tightened to `area-01` alone); `tests/container/home-probe.sh` 17 of 17.

## Tested 2026-11-24: `doctor` as root, as the driver user and as others (plan 4a)

Observed in the container of `tests/container/run.sh` (Ubuntu 26.04.1 LTS, systemd 259
(259.9-0ubuntu0.1), gpg (GnuPG) 2.4.8, gh 2.46.0, OpenSSH 10.2p1, the binary built from the tree
at `ac2945b` plus the new rows), no network. `tests/container/run.sh` **160 passed, 0 failed**
(118 earlier rows and 42 new); `tests/container/home-probe.sh` 17 of 17 with the Dockerfile's
added packages.

- **The driver half's child** (`factoryctl --color never doctor m39 --after-root`), read from
  `/proc` while it waited on the socket, with root's `doctor` at a pseudo-terminal (`script`,
  its `tty_nr` 34816) and `FACTORYCTL_TEST_LEAK=1` in root's environment:
  - `tty_nr` 0, and `pgrp` and `sid` equal to its pid: no controlling terminal, its own session;
  - `Uid: 1002 1002 1002 1002`, `Gid: 1003 1003 1003 1003`, `Groups: 1001 1003`, exactly
    `id -G driver` (1001 is `factoryctl-drivers`), so the socket accepted it;
  - fd 0 `/dev/null`, fds 1 and 2 `pipe:[…]`, fd 3 the socket, none on `/dev/pts` or a tty;
  - its environment exactly `HOME=/home/driver LANG=C.UTF-8 LOGNAME=driver
    PATH=/usr/local/bin:/usr/bin USER=driver`; the variable root had did not reach it;
  - the output in one piece: the root heading and rows, then `…: the driver user's checks (as
    driver)`, then the child's lines; at the pseudo-terminal the marks are coloured, through
    `| cat` there is no escape byte.
- **sudo:** Ubuntu 26.04 has two implementations. With both packages installed (`sudo`
  1.9.17p2-1ubuntu3.2 and `sudo-rs` 0.2.13-0ubuntu1.2) the alternative `/usr/bin/sudo` points at
  `/usr/lib/cargo/bin/sudo` (sudo-rs) in auto mode; `sudo` alone points it at `/usr/bin/sudo.ws`.
  `sudo -n -l -U builder`, as root:
  - not allowed: `User builder is not allowed to run sudo on <host>.`, exit 0, from both. sudo.ws
    also prints `sudo: unable to resolve host <host>: Temporary failure in name resolution` on
    standard error with no network; doctor reads both streams, so it still passes;
  - in the `sudo` group: `User builder may run the following commands on <host>:` then
    `(ALL : ALL) ALL`, exit 0, from both (sudo.ws first prints its `Matching Defaults entries`).
  doctor's rule (`is not allowed to run sudo` with exit 0 or 1; `may run the following commands`)
  matches both: `✓ sudo: driver, builder cannot use sudo`, and `✗ sudo: builder may use sudo …`
  in the group. No code change was needed.
- **cron and at, as shipped** (`cron` 3.0pl1-200ubuntu1, `at` 3.2.5-2.2ubuntu2, installed with
  `--no-install-recommends`): no `/etc/cron.allow`, `/etc/cron.deny` or `/etc/at.allow`;
  `/etc/at.deny` `root:daemon 0640`, a list of system accounts (`alias`, `backup`, `bin`, …,
  `www-data`) without `builder`. As `builder`: `crontab -l` says `no crontab for builder` (allowed)
  and `at -l` exits 0 (allowed). doctor's line matches: `✗ cron and at: builder may use cron …
  sudo tee -a /etc/cron.deny` and the same for `at`. After those two fixes, `✓ cron and at:
  builder can use neither`, and `crontab -l` says `You (builder) are not allowed to use this
  program (crontab)`, `at -l` `You do not have permission to use at.`. With neither `at` file,
  `at -l` was refused too (`at`'s rule: neither file, only root), as doctor assumes; with neither
  cron file, cron allows everyone (Debian's rule), as doctor assumes.
- **gpg:** `gpg --batch --no-tty --no-autostart --homedir <empty> --with-colons --show-keys` on
  the armoured secret-key export gives `sec` as its first record (gpg 2.4.8), and doctor reads
  its expiry (`✓ signing key: no expiry`). After doctor, no `gpg-agent` process was running and
  no `factoryctl-doctor-gpg-*` folder was left in `/root`.
- **Found and fixed** (`05b720b`, `ac2945b`): with `/etc/factoryctl/credentials` root `0700`, the
  driver half cannot `lstat` the build's credentials folder; it said `cannot be read … Fix its
  permissions`, so `sudo factoryctl doctor` could never pass and the fix it named would open the
  folder. It is now `! credentials folder: … cannot be seen by the driver user (a folder above it
  is closed to it, which is right: leave it so). The root half checks the folder and its files`.
- **An accept request pending:** doctor as the driver user and as root printed `✗ session
  service: an accept request is pending (…)` and did not connect; the baseline's modification
  time (`stat %y`, to the nanosecond) was unchanged and the request still there. Then `run
  foreground` (with a stand-in `gh`, see `tests/container/README.md`) passed its preflight
  without spending it: its first session's first line was `factoryctl: accepted <that nonce> no
  change`, and the driver's log held `config_accepted` right after `session_started` (ruling R1).
- **Not checked here** (as before): the driver user's lingering, the checkout readable by the
  driver user, the managed settings and `/etc/gitconfig` are missing in the container, so doctor
  shows their `✗` lines; they are a server's, and D7 set the first two up for itself only.
- **Correction, the same day (Task 9 fix round 1).** The bullet "Found and fixed" above quotes a
  warning that promised a check the root half did not make. The root half's `credential files`
  row now checks `/etc/factoryctl/credentials/<build>` itself (a folder, not a link, root's,
  `0700`; through a link or a non-folder no file is checked) and its parent (not a link, root's,
  not writable by group or others), and the driver half's line is now `! credentials folder:
  /etc/factoryctl/credentials/m39 cannot be seen as driver (a folder above it is closed to it);
  the root half checks it: sudo factoryctl doctor m39`. Seen in the container: with the folder at
  `0755` the root half says `✗ credential files: /etc/factoryctl/credentials/m39 has mode 0755;
  it must be 0700 …`. `tests/container/run.sh` **161 passed, 0 failed**.

## Tested 2026-11-27: the driver's hang-up and each session's own IPC (plan 4d)

Observed in the container of `tests/container/run.sh` (Ubuntu 26.04.1 LTS, systemd 259
(259.9-0ubuntu0.1), the binary built from the tree at `a924c1f` plus Task 7's change), no
network, the stub `claude` (no Node in the image). `tests/container/run.sh` **228 passed, 0
failed**; after the fix round (the whole group's grace, the fail-safe watch, and X5's Node row
now a `SKIP` rather than a pass) **227 passed, 0 failed, 1 skipped**, with the same timings.

| Test | Result |
|---|---|
| The service's side of a hang-up (ruling R4): `factoryctl session` looks at fd 0 (the connection) every second while `claude` runs, with `epoll` (`EPOLLIN`, `EPOLLRDHUP`, `EPOLLHUP`: nix's `poll` cannot report `POLLRDHUP`); a hang-up sends `SIGTERM` to `claude`'s group; the whole group then has 10 s (the leader's exit is seen with `waitid(WNOWAIT)`, so it stays a zombie, reserving its pid and so the group's number, until after the last `killpg`; the group is empty when no other process in `/proc/<pid>/stat` has its group id, field 5 read after the last `)`), and `SIGKILL` goes to the group only if members remain; a socket that cannot be watched (no `epoll` set, or `epoll_wait` failing other than `EINTR`) is ended the same way, with a line on standard error | built (first with `SIGKILL` as soon as `claude` exited, corrected in the Task 7 fix round to give the whole group the grace; in fix round 2 the leader is reaped only after the last signal); unit tests on a socket pair (close, `shutdown` both ways, data then close, a child that ignores `SIGTERM`: killed after 10 s; a member that takes 2 s to finish on `SIGTERM` finishes by itself; data alone is no hang-up and stays unread) and through a test watch (setup failing, the watch failing mid-session) |
| A client that shuts its writing down after its request (`socat` at its input's end) | a hang-up: the long session ended `exit 143` (`SIGTERM`) 0.4 s after; no process of `builder` left. The test's client now keeps its end open (`socat … -,ignoreeof`), as the driver does |
| `stop abort m39` during a long session (the stub's actions `sleep 300`) | no session unit 1.1 s after the command (1.2 s in an earlier run) (the driver looks at the stop file every 2 s, the service at the socket every 1 s); no process of `builder`; `run_ended stop_abort`, exit 0; `session_ended -1 aborted`; the session log ends with the driver's note; no write to GitHub's stand-in |
| `kill -9` of the driver | no session unit 0.2 s after (the kernel closes the driver's end); no process of `builder`, no driver left |
| `SIGTERM` to the driver | no session unit 0.2 s after; `run_ended interrupted`, exit 1 |
| The exit line's step (`ExecStopPost=+`) after the driver had gone | it ran and ended (the units went away; `Failed with result 'exit-code'`, the session's 143); no panic in the journal. Its write to the closed socket fails, and the code ignores the error (Rust ignores `SIGPIPE`), so it exits 0 |
| `PrivateIPC=yes`, `RemoveIPC=yes`, `PrivateDevices=yes` (ruling R7: `PrivateDevices=` first, `TemporaryFileSystem=/dev/shm` if it broke anything) | kept: nothing broke. The session's `/dev`: `char core fd full hugepages log mqueue null ptmx pts random shm stderr stdin stdout tty urandom zero`; `/dev/shm` a tmpfs; `/dev/mqueue` shows the session's own queues |
| A file in `/dev/shm`, a POSIX message queue (`mq_open`) and a System V queue (`ipcmk -Q`) made by one session | each seen by that session; none seen by the next session, nor by the host |
| Under the unit: the stub's `claude --version`, `/bin/sh`, `/dev/urandom`, `/dev/zero`, `/dev/null` | all worked |
| The root step under the new lines | a drop-in's `ExecStartPre=+` after it still saw the tmpfs home and `~/Projects`, and row 9's comparison held |
| Real Claude Code and Node (and the test tools: Playwright's Chromium uses `/dev/shm`) under `PrivateDevices=yes` | *to verify* on the server: the image has neither |

A probe detail: nix 0.30's `mq_open` with no attributes calls `mq_open(3)` with no mode either,
so `O_CREAT` reads garbage and fails `EINVAL`; the test's `mq-probe.rs` passes an attribute set.

## Tested 2026-11-27: `KillMode=mixed` for the driver's unit (plan 4d, final review)

The driver's unit (`packaging/systemd/factoryctl-driver@.service`) has `KillMode=mixed`, so that
`systemctl stop` of a background run gives `SIGTERM` to the driver alone and a `gh` it is
running (in its own process group, at most 15 s) can finish.

| Fact | Result | Source |
|---|---|---|
| `KillMode=mixed`: `SIGTERM` goes to the main process; `SIGKILL` then goes to every remaining process of the unit's control group, once the main process has exited or `TimeoutStopSec=` has passed. `control-group` (the default) sends `SIGTERM` to every process of the group at once | confirmed | the systemd 257 man page `systemd.kill(5)` (`KillMode=`, laptop, 257.13-1~deb13u1); the container's image has no man pages |
| The same, under systemd 259 (259.9-0ubuntu0.1), in the container of `tests/container/run.sh`: a service whose main process, on `SIGTERM`, waits for a child that runs 3 s more, then exits | `control-group`: both the main process and the child got `SIGTERM`. `mixed`: only the main process did; the child finished by itself, then the main process exited and the stop completed | observed 2026-11-27 |
| What it means for the driver: it waits for a running `gh` (never longer than its 15 s bound), ends the session, writes `run_ended` (`interrupted`) and exits; the default `TimeoutStopSec=` (90 s, `DefaultTimeoutStopSec=` of the user manager) is the backstop | follows from the two rows above; the default timeout is from `systemd-system.conf(5)` 257 | *to verify* in the server's own user manager configuration |

## Tested 2026-12-02: each build's managed settings, mounted in its sessions (0.2.0, Task 7)

The container test (`tests/container/run.sh`, rows M1 to M4 and W), Ubuntu 26.04.1, systemd 259
(259.9-0ubuntu0.1), the real session unit with
`BindReadOnlyPaths=/etc/factoryctl/claude-code/m39:/etc/claude-code` (no `-`), privileged, no
network, a stub `claude`. 278 rows passed, 1 skipped (Node absent).

- **The mount:** the session saw only `managed-settings.json` in `/etc/claude-code`, the build's
  own (same content); the server's own file and its `managed-settings.d/` were hidden; `nobody`,
  outside, saw the server's. Writing the file, creating a file in the folder, `umount` and writing
  the source all failed from the session.
- **The source missing:** the unit never ran a step. The journal:
  `Failed to set up mount namespacing: /etc/claude-code: No such file or directory`, `Failed at step
  NAMESPACE spawning /usr/bin/factoryctl`, `Control process exited, code=exited,
  status=226/NAMESPACE`, `Failed with result 'exit-code'`. The driver received no line at all: the
  connection was reset (`socat`: `read(5, …): Connection reset by peer`). So `run`'s own check must
  name a missing source first, and it does: `run foreground` exited 5 with `The build's managed
  settings, which every session of m39 must see, are not right: /etc/factoryctl/claude-code/m39 does
  not exist.` and `Run sudo factoryctl init settings m39, then run this again.`, and no session
  started.
- **The source unreadable (`0700`), writable by others, without the hook, with an extra entry, or
  owned by another user:** the root step refused (exit 3, `status=3/NOTIMPLEMENTED` in the journal),
  and its one line named the problem and `init settings m39`; the driver then saw
  `factoryctl: exit -1`. `claude` never ran.
- **A stale unit** (the rendered unit without the mount) with a valid file in the server's
  `/etc/claude-code`: the root step said `ready`, then the wrapper refused:
  `/etc/claude-code/managed-settings.json is not m39's own managed settings (…), so the session unit
  is stale or mounts another folder: it is another file. Run sudo factoryctl init units m39, then
  sudo systemctl daemon-reload.`, `exit 1`. After `init units` and `daemon-reload` the session ran.
- **A file replaced by `init settings`** (a temporary file renamed in) was what the next session
  saw.

## Tested 2026-12-02: no user namespaces in a session (0.2.0, Task 10)

Earlier probe, 2026-11-30: in an Ubuntu 26.04 container (systemd 259), `unshare -Urm` covered a folder
without `RestrictNamespaces=~user` and failed (`Operation not permitted`) with it, in a child process
too; the read-only settings mount could still be read and `git --version` ran. On the laptop (a
Debian kernel, a systemd user service), Chromium's headless shell, build 1234, worked with
`--no-sandbox`, and with its own sandbox worked without the line and stopped with "No usable
sandbox" with it.

The container test (`tests/container/run.sh`, rows N0 to N3), Ubuntu 26.04.1, systemd 259
(259.9-0ubuntu0.1), the real session unit, privileged, no network, a stub `claude`:

| Row | What | Result |
|---|---|---|
| N0 | the unit with only the `RestrictNamespaces=` line removed (the control): `unshare -Urm` with a tmpfs over `/etc/claude-code`, in the session and in a child process | rc 0, the folder empty: it covers |
| N1 | the real unit, the same commands | `unshare: unshare failed: Operation not permitted`, in the session and in the child; `/etc/claude-code` still showed `managed-settings.json` |
| N2 | `systemctl show -p RestrictNamespaces` for the loaded unit | `RestrictNamespaces=cgroup ipc net mnt pid uts time`: systemd lists the kinds it allows, and `user` is not among them |
| N3 | the same session: `git --version`, a signed commit (`G` or `U`), the stub's init and result lines, the root step's `ready`, the exit line | all worked |

`Seccomp: 2` is not checked: other lines of the unit already add a filter, so it cannot fail. Real
Claude Code, .NET, NuGet and Playwright's Chromium under the line: *to verify* on the server.

## Tested 2026-12-02: no user manager, no system bus, no other process (0.2.0, Task 17)

The container test (`tests/container/run.sh`, rows L1 to L9), Ubuntu 26.04, systemd 259.9-0ubuntu0.1,
with the server's packages added to the image: `polkitd 127-2ubuntu1.1`, `libpam-systemd
259.9-0ubuntu0.1`, `dbus-user-session 1.16.2-2ubuntu4` (`pkaction` for
`org.freedesktop.login1.set-self-linger`: implicit any, inactive and active all `yes`). The real
session unit with `TemporaryFileSystem=/run/user:ro`, `InaccessiblePaths=-/run/dbus` and
`PrivatePIDs=yes`, privileged, no network, a stub `claude` whose actions are shell lines. The probe
of each session lists `/proc`, the cgroup of each process it sees, every
`/proc/<pid>/root/run/user/<uid>/bus` and `/proc/<pid>/root/run/dbus/system_bus_socket` it finds (and
tries `systemd-run --user` and `loginctl enable-linger` through each), `/run/user`, `/run/dbus`,
`loginctl enable-linger` with and without the name, `busctl --system list`, and `systemd-run --user`.

| Row | What | Result (the session's raw lines, `act: ` dropped) |
|---|---|---|
| L7 | the control: a copy of the unit with only the three lines removed; no user manager | `pid1 /sbin/init`; 14 processes outside the unit seen (the container's own, `polkitd`, the driver's user manager); `linger-via <pid> rc=0` through the `/proc/<pid>/root` of root's processes; `linger-self rc=1 Could not enable linger: No such device or address` (no logind session) but `linger-name rc=0`: the linger file was made and `user@<uid>.service` was `active` after |
| L7 | the same, with a user manager and a job in it started by root first | `procs 18 outside 14 via yes`, `linger-via … rc=0`, and `userrun rc=0 Running as unit: l-escape.service` |
| L1 | the real unit, no user manager | `pid1 /usr/bin/factoryctl session`; `procs 4 outside 0 via no`; `run-user []`; `run-dbus [ls: cannot open directory '/run/dbus': Permission denied ]`; `linger-self` and `linger-name rc=1 Failed to connect to system scope bus via local transport: Operation not permitted`; `userrun rc=1 Failed to connect to user scope bus via local transport: No such file or directory`; no linger file, no user manager and no `sleep 777` after |
| L2 | a user manager and a job in it (`systemd-run --user -M <builder>@ … sleep 900`) started by root before the session (the root step replaced by a drop-in that says ready, since it now refuses that session: L5) | the same lines as L1: `procs 4 outside 0 via no`, no route through `/proc`, the buses unreachable; nothing outlived it |
| L3 | the same, the manager and its job started while the session waited | the same lines as L1 |
| L4 | the system bus's socket made again while the session waited (`systemctl stop dbus.service dbus.socket; systemctl start dbus.socket dbus.service; systemctl restart systemd-logind`) | `run-dbus [ls: cannot open directory '/run/dbus': Permission denied ]`, `system-bus Failed to connect to system scope bus via local transport: Operation not permitted`, lingering refused; outside the session the bus worked again |
| L5 | `doctor`, `run` and the root step with `user@<uid>.service` active, with the linger file alone, and with neither | the root step: `factoryctl: refused the build user builder has a user manager: user@1001.service is active. …` and `… lingers (/var/lib/systemd/linger/builder): … Run: sudo loginctl disable-linger builder`; `doctor`'s `✗ user manager` with the same text, `run`'s refusal too; with neither, `✓ user manager` and the session ran |
| L6 | a signed commit in the session; `systemctl stop` of a running session | `signed U L6: signed`, its `gpg-agent` a process of the session's own namespace (pid 5); the unit gone 0.2 s after `systemctl stop`, the last line `factoryctl: exit 143`, no process of the build user left |
| L8 | `varlinkctl list-methods` on each `/run/systemd/io.systemd.*` the session sees | see below |
| L9 | process 1, a `SIGTERM` to it alone, an orphan | inside, `pid1 /usr/bin/factoryctl session`, `claude` pid 22, its actions' shell 23; the unit's `MainPID` was `/usr/bin/factoryctl session` with `NSpid: <host pid> 1`; an orphaned `sleep 1` had `PPid` 1 and was reaped (`orphan 55 reaped`); `kill -TERM <MainPID>` ended the unit in 0.2 s, the last line `factoryctl: exit 143` (the hang-up's path: `SIGTERM` to `claude`'s group), no process left |

**L8, systemd's other sockets** (the real unit, 2026-12-02): the session sees
`io.systemd.AskPassword` (`Ask`), `io.systemd.Credentials` (`Decrypt`, `Encrypt`),
`io.systemd.FactoryReset` (`CanRequestFactoryReset`, `GetFactoryResetMode`), `io.systemd.Hostname`
(`Describe`, and `io.systemd.service.*`: `GetEnvironment`, `Ping`, `Reload`, `SetLogLevel`),
`io.systemd.Login` (`CreateSession`, `ReleaseSession`, `io.systemd.service.*`),
`io.systemd.ManagedOOM` and `io.systemd.Manager` (both: `io.systemd.ManagedOOM.SubscribeManagedOOMCGroups`,
`io.systemd.Manager.Describe`, `Reexecute`, `Reload`, `io.systemd.Unit.List`,
`io.systemd.UserDatabase.GetGroupRecord`, `GetMemberships`, `GetUserRecord`, `io.systemd.service.*`),
and cannot connect to `io.systemd.MuteConsole` or `io.systemd.sysext` (`Permission denied`).
`CreateSession` with `{}`: `Invalid argument {"parameter":"UID"}`; with the parameters pam_systemd
gives (its own `UID`, `Service`, `Type` `unspecified`, `Class` `user` and then `manager`):
`Method call io.systemd.Login.CreateSession() failed: Permission denied`, and logind listed no session
of the build user after. `io.systemd.Manager.Reload`: `io.systemd.InteractiveAuthenticationRequired`
(`Reexecute` was not called, so that, were it allowed, the container's systemd would not be
re-executed under the later rows). `systemctl --machine=builder@.host --user is-system-running`: `Failed to connect to system scope bus
via machine transport: Protocol error`. None of these started a process outside the unit, turned
lingering on or started a user manager: after L8 there was no linger file, no user manager, no logind
session and no process of the build user.

**In the container, a user manager started again at once does not start** (systemd 259.9): with
`loginctl terminate-user` and `systemctl stop user@<uid>.service` just done, a `systemctl start
user@<uid>.service` hung for its 90 s start timeout: logind, still ending the old user, failed to stop
`user-runtime-dir@<uid>.service` ("Transaction … is destructive") and removed the new manager's
session. The test's cleanup stops both units and waits until `loginctl show-user` no longer knows the
user. Not a factoryctl matter; noted so the rows are not misread.

**`factoryctl session` as process 1** (decision 15): a namespace's process 1 gets only the signals
it has a handler for, and from an ancestor namespace `SIGKILL` and `SIGSTOP` too (pid_namespaces(7)),
so the wrapper installs handlers for `SIGTERM`, `SIGINT` and `SIGHUP` first thing; orphans of the
session come to it, and it reaps them between its waits (`waitid(P_ALL, WNOWAIT)` to peek, then by
pid, never `claude`'s or a running capture's). `systemctl stop` sends `SIGTERM` to every process of
the unit (`KillMode=control-group`), so `claude` ends either way (L6); a `SIGTERM` to the wrapper
alone is what needs the handler (L9).

## The login check's rows, 2026-12-03 (0.2.0, Task 15)

Ubuntu 26.04 container, `--network none`, the image's own `gh` 2.46.0 (`2.46.0-4`) and OpenSSH
10.2p1 (`Ubuntu-2ubuntu3.8`); `tests/container/run.sh`, rows G1 to G4. Run with `LC_ALL=C`.

| Case | What the tool printed | The row |
|---|---|---|
| `gh api user`, no network | `error connecting to api.github.com` / `check your internet connection or https://githubstatus.com`, exit 1 | `gh login [unreachable]` |
| `gh api user`, a closed port (`GH_HOST=127.0.0.1:9`) | `Get "https://127.0.0.1:9/api/v3/user": dial tcp 127.0.0.1:9: connect: connection refused`, exit 1 | (`unreachable` by `gh_kind`) |
| `ssh -T` to `github.com`, no network | `ssh: Could not resolve hostname github.com: Temporary failure in name resolution`, exit 255 | (`unreachable`) |
| `ssh -T`, the ssh server stopped | `ssh: connect to host localhost port 22: Connection refused`, exit 255 | `deploy key <repo> [unreachable]` |
| `ssh -T`, the server refusing the key | `git@localhost: Permission denied (publickey,password).`, exit 255 | `deploy key <repo> [rejected]` |

Each matches the words `gh_kind` and `deploy_key_row` read (seen on 2026-12-01 with the same
versions). The server's tools are *to verify* ([10](../docs/10-open-questions.md)).

## The journal namespace `factoryctl`: facts to verify on the server (0.3.0, #94, ruling R19)

Read on 2026-12-18 on the laptop, systemd 257 (`257.13-1~deb13u1`, Debian 13): `man journald.conf`
and the unit files in `/usr/lib/systemd/system/`. The server runs Ubuntu 26.04, systemd 259.

Then run on 2026-12-18 in the container test (0.3.0 plan 3, Task 11: rows J1 to J6 of
`tests/container/run.sh`), Ubuntu 26.04.1 with systemd `259.9-0ubuntu0.1`, the namespace set up as
on a server (the package's socket drop-in, `init tool`, the commands it prints) and the server's own
limits in `/etc/systemd/journald.conf.d/50-server.conf` (`SystemMaxUse=32M`, `MaxRetentionSec=30day`).
The Status column says what that settled; the server's own systemd is still to verify for each row.

| Fact | Read where | Status |
|---|---|---|
| The smallest journal file is 512 KiB, and a file is an eighth of `SystemMaxUse=` by default (capped at 128M), so below 4 MiB fewer than eight files fit (`MIN_JOURNAL_MEGABYTES`, `MIN_FILE_BYTES`) | the eighth and the 128M cap: journald.conf(5), 257; the 512 KiB: **recalled from systemd's source, not read** | the eighth seen in the container (259.9, J6): with `SystemMaxUse=32M` the namespace's one file is 4 MiB (4194304 bytes, arena 4194032); the 512 KiB minimum and the 128M cap to verify |
| What `0` means for the size settings (`SystemMaxUse=`, `SystemKeepFree=`, `SystemMaxFileSize=`): journald.conf(5) says `0` turns a setting off only for `MaxRetentionSec=` and `MaxFileSec=`. `init tool` refuses a server size of `0` until this is known (R18) | journald.conf(5), 257 | `SystemMaxUse=0` seen in the container (259.9, J6): journald says `max 0B, 0B free`, a limit of nothing, not "no limit", so refusing a server's `0` (R18) is right; `SystemKeepFree=0` and `SystemMaxFileSize=0` to verify |
| `systemd-analyze --no-pager cat-config systemd/journald.conf` prints each file after a line `# <absolute path>`, the main file first, then the drop-ins in order, and exits 0 even when `/etc/systemd/journald.conf` is absent (defaults under `/usr/lib`) | not run (the laptop's systemd is not probed) | seen in the container (259.9, J1, J6): exit 0; each file after a whole line `# <absolute path>`, `/etc/systemd/journald.conf` first, then the drop-ins by file name across `/etc` and `/usr/lib` (`/etc/…/50-server.conf` before `/usr/lib/…/syslog.conf`); the stock `journald.conf` holds the comment line `# /etc/ if the original file is shipped in /usr/), or by creating "drop-ins" in`, which is no header (`file_header` takes only `# ` and a path with no blank); with no `/etc/systemd/journald.conf`, exit 0 and the drop-ins alone. The server's: to verify |
| The namespace's sockets are `/run/systemd/journal.factoryctl/{socket,stdout,dev-log}` from `systemd-journald@.socket` (`SocketMode=0666`, `StopWhenUnneeded=yes` in the template), and the varlink socket `io.systemd.journal` is a separate unit already `0600`; the package's drop-in's `SocketMode=0600` covers all three | `/usr/lib/systemd/system/systemd-journald@.socket`, `systemd-journald-varlink@.socket`, 257 | seen in the container (259.9, J1, J3, J6): `socket`, `stdout` and `dev-log` are root `0600` with the drop-in, their folder root `0755`; **the varlink socket `io.systemd.journal` is root `0666`**, not `0600` (its own unit's: the drop-in does not cover it), but journald answers a `Rotate` from the build user or the driver user with `{"error":"org.varlink.service.PermissionDenied"}` and root's `Synchronize` with `{}`; journald also keeps `seqnum` and `synced` there. Stopping the socket and the service leaves the socket files in place (no `RemoveOnStop=`), and starting the socket makes a removed one again, root `0600`. The server's: to verify. **0.4.0, #130** (container, 259.9): the varlink socket is `systemd-journald-varlink@.socket`'s (`SocketMode=0666`, so "already `0600`" above does not hold on 259). A drop-in with `SocketMode=0600` for that unit makes it `0600`, kept after a restart of the namespace's journald and after `daemon-reload`. On a socket already made `0666`, `daemon-reload` and a restart of the service alone leave it `0666`; `restart systemd-journald-varlink@factoryctl.socket` makes it `0600` and restarts journald too. The socket is not there until journald first starts. A service start gives the sockets the group `systemd-journal` (mode unchanged) |
| The commands `init tool` prints: `sudo systemctl daemon-reload` (the package's drop-in), `sudo systemctl enable --now systemd-journald@factoryctl.socket`, and `sudo systemctl restart systemd-journald@factoryctl.service` when it runs, so it reads new limits | the template's `[Install] WantedBy=sockets.target`, 257; a running journald reading its settings only at start is not documented there | seen in the container (259.9, J1, J4 to J6): `daemon-reload` and `enable --now systemd-journald@factoryctl.socket` exit 0 (`Created symlink '/etc/systemd/system/sockets.target.wants/systemd-journald@factoryctl.socket'`); `systemctl restart systemd-journald@factoryctl.service` reads changed settings (`MaxLevelStore=` and `SystemMaxUse=` took effect at the restart, not before). The server's: to verify |
| `SystemMaxFiles=` "defaults to 100" and counts the archived files ("only archived files are deleted … active files will stay around"); with `MaxFileSec=1day` that is about 100 days, so `init tool` writes a count that never binds (R16) | journald.conf(5), 257 | not seen (the container's namespace keeps one file); to verify |
| A namespace reads `/etc/systemd/journald@NAMESPACE.conf` and its own drop-in folders, not the server's `journald.conf`, and its `Storage=` defaults to `persistent` | journald.conf(5), 257 | its own drop-in folder seen read in the container (259.9, J5, J6: `MaxLevelStore=emerg` and `SystemMaxUse=0` there took effect); that it leaves the server's `journald.conf` out is not told apart here (both say 32M); its files are in `/var/log/journal/<machine-id>.factoryctl/` (kept on disk, as `Storage=persistent` asks). The server's: to verify |
| The root step's entry (Task 8): one datagram of `KEY=value\n` lines (no value holding a newline, so the length-prefixed form is never needed) sent to the namespace's `socket` (`ListenDatagram=/run/systemd/journal.%i/socket`) is one entry; journald adds the trusted `_UID=` of the sender from the socket's credentials (`PassCredentials=yes` in the template); a datagram too large for the socket would need the native protocol's sealed memfd, which factoryctl does not use: it refuses an entry over 32 KiB (its entries are a few KiB) | the native protocol is systemd.io's "Native Journal Protocol", which sd_journal_print(3) of 257 names but the laptop does not hold: **recalled, not read**; the socket and `PassCredentials=` from `systemd-journald@.socket`, 257; `_UID=` as a trusted field from systemd.journal-fields(7), 257 | seen in the container (259.9, J2, J3): one datagram is one entry with the fields sent, journald adding `_UID` `0`; the build user's, the driver user's and a session's datagrams are refused at each socket (`sendto`/`connect`: permission denied). The memfd path is never used. The server's: to verify |
| `journalctl --namespace=factoryctl --sync` asks that namespace's journald to write what it was sent to disk and returns when it has; `journalctl --namespace=factoryctl --output=json --output-fields=… --all FACTORYCTL_ENTRY=<id>` gives each matching entry as one JSON object a line, a field as a string, or a list of its bytes when it is not printable UTF-8, or a list of values when the entry holds it more than once, and `null` over 4096 bytes without `--all` | journalctl(1), 257 (`--sync` added in 228, `--output-fields` in 236) | seen in the container (259.9, J2, J5): `--sync` returns once the entry is written (journald logs `Received client request to sync journal (with offlining)`); the search gives each entry as one JSON object a line, its fields as strings; with `MaxLevelStore=emerg` the entry is never found (the reply is then `unjournaled`). Lists of bytes or of values not seen. The server's: to verify |
| The root step (`ExecStartPre=+`) sees the session unit's `TemporaryFileSystem=` and binds (above), so it must still reach `/run/systemd/journal.factoryctl/` and its varlink socket from there; and how long the write, the save and the read back take (the issue's container try: 27 to 58 ms) | not run on the laptop (nothing here touches its journal) | seen in the container (259.9, J2): the root step writes and reads back its entry from where it runs (no `unjournaled` line); an entry sent as it sends one, then `--sync` and the search, took 517 to 537 ms each (five tries in each of four runs), against the 5 s the root step allows, much more than the issue's 27 to 58 ms (the sync offlines the journal file). With nothing sent the root step also waits up to 1 s for the request line, so a connection that sends nothing now ends 31 to 32 s after it was made (row 12). The server's: to verify |
