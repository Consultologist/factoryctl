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
