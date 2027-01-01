# 07 The build server

The reference setup, as built and tested for the M39 build (an Ubuntu 26.04 VPS). `factoryctl setup`
prints these steps with a build's values filled in; `factoryctl doctor` checks the ones it can.
Placeholders: `<admin>`, `<builder>`, `<driver>`, `<host>`, `<port>` (the real values are in the
private `vps-setup` repository).

**Changed by the 2026-11-21 review:** M39 ran the driver and the sessions as one user. factoryctl
adds a **driver user**, so a session cannot reach the token that merges, the stop file or the
driver's state ([06](06-safety.md#1-two-users-the-driver-and-the-sessions)). The driver starts
sessions through a socket-activated systemd service, with no sudo rule (**Decided**, question 17;
[the session service](#the-session-service) below).

## Accounts

**Decided:** one admin and two regular users. The existing build user (`<builder>`) keeps the
sessions and its checkouts; the driver user (`<driver>`) is new. **Since plan 3c** (Decided,
2026-11-24) the build user's Claude Code login, deploy keys and signing key move out of its home,
into a root-owned credentials folder that systemd hands to each session
([the session's home](#the-sessions-home-and-its-credentials)).

**Why a second unprivileged account:** a session runs as `<builder>`, so it can read and write
everything `<builder>` owns. The driver holds what a session must not reach: the token that can
merge (with it, a session could merge its own PR around the gate), and the stop file and the state
(with them, a session could cancel the owner's stop, reset its session count or forge the tamper
baseline). On Linux, only a different user keeps these apart; one account cannot keep a secret from
itself. The other ways were weighed and not chosen:
- **the driver as root:** no new account, but the program that parses GitHub's answers and runs all
  night would have full control of the server, so any bug in it would be a root bug;
- **a systemd service with a temporary user** (`DynamicUser=`): no account to create, but its user
  id changes from run to run, which makes the read access to `<builder>`'s files and the owner's
  `stop` and `watch` awkward.

A plain account with no sudo is the simplest of the three and gives the least away.

**Several builds, a pair of users each (Decided, the owner, 2026-12-22, 0.4.0, #80, #85; 0.2.0 to
0.3.0 allowed one config per server).** `/etc/factoryctl/builds` may hold several configs, and one
build runs at a time ([05](05-configuration.md)). **Each build has its own pair: a driver user and
a build user, never shared** with another build, and one build's driver user is never another's
build user; a build user shares no group with another build's driver user. `run`, the root step,
`doctor` (`builds apart`) and `init accounts` refuse otherwise, naming both configs. Within a build,
the build user is never in `factoryctl-drivers` nor shares a group with `<driver>` (the primary
groups included): `run` and the root step refuse it at every session, naming the `sudo gpasswd -d`
that ends it (R2-8). The driver reads the checkouts through the ACL below, never through a group.
**Driver users of different builds are not trusted with each other** (choice 3): each is in
`factoryctl-drivers`, which opens the session sockets (each build's root step serves only its own
driver user) and the server lock's folder, and nothing more; no driver user can read another's
state.
**Every build's config stays readable** by every driver user and build user (installed `0644`):
each reads them all to keep the builds apart, and one it cannot read stops it (`builds_clash`).
**A config changes only when no build runs.**

**The server lock** is `/run/factoryctl-drivers/server.lock`, `0660` in a sticky `1770` folder,
both `root:factoryctl-drivers`, from the package's `tmpfiles.d` file ([05](05-configuration.md)).
`doctor` (`server lock`) checks the group's modes too: the folder `rwx` and `server.lock` read and
write for `factoryctl-drivers`, without which a driver's `run` cannot open it.

**One driver token per build.** Each build's driver user holds its own driver token, a
fine-grained token limited to that build's repositories ([below](#the-two-tokens-permissions)).
factoryctl cannot tell two tokens apart, so this is documented, not checked: never copy one
build's driver token to another.

**A project's next build on the same pair.** factoryctl refuses a pair shared by two installed
configs, but once the old config is removed it cannot tell that the users served an earlier build.
Before a project's next build reuses the pair, with no build running, as `<admin>` (`factoryctl
setup <build>` prints these steps at the end of its accounts step, step 3, with the pair's names
filled in and the old build left as `<old build>`; it prints them, never acts):

1. Keep what you want from the old build first: its logs and state in `<driver>`'s `[paths] state`
   folder (`<state>/<old build>/`), and its root step baseline in `/var/lib/factoryctl/<old build>/`.
2. Remove the old build's files: its config (`/etc/factoryctl/builds/<old build>.toml`, moved out
   of the folder), its units (`sudo systemctl disable --now factoryctl-session-<old build>.socket`,
   then `/etc/systemd/system/factoryctl-session-<old build>.socket` and `…@.service`, and `sudo
   systemctl daemon-reload`), its managed settings (`/etc/factoryctl/claude-code/<old build>/`),
   its template (`/etc/factoryctl/templates/<old build>/`), its credentials
   (`/etc/factoryctl/credentials/<old build>/`) and its baseline folder.
3. As `<driver>`, remove `<state>/<old build>/`, and as `<builder>`, the old checkouts and
   worktrees the new config does not name (the checkout, the worktrees folder, the content
   checkouts).
4. Replace the tokens and keys if the new build's repositories differ: the driver token and the
   session token are limited to the old build's repositories, and the deploy keys belong to them.
5. Then install the new build's config and follow `factoryctl setup <new build>`; `sudo factoryctl
   doctor <new build>` checks each step.

| Account | Purpose | Rights |
|---|---|---|
| `<admin>` | you, administering the server | sudo **with a password**; SSH with key + password + TOTP |
| `<driver>` (new) | runs the driver (`factoryctl run`, `stop`, `grant`, `stage`, `accept`, `log`, `watch`, `events`, `status`, `rulings`, `doctor`; `stop`, `grant`, `stage` and `accept` refuse any other user) and the terminal multiplexer | **no sudo, no password**; SSH from `localhost` only, with its key (the owner's terminal, see [SSH](#ssh)); **lingering**; in the `factoryctl-drivers` group (may open the session socket); **read** access to `<builder>`'s checkouts and worktrees (the sessions' configuration, the template, and the repositories' `.git` are read by the session service's root step instead); the driver token. No deploy keys, no signing key, no Claude Code login |
| `<builder>` | runs the sessions (started by the session service) | **no sudo, no password**; **no SSH at all** (maintenance through `machinectl shell <builder>@` from the admin, see [SSH](#ssh)); **no lingering and no user manager** (new: herdr moves to `<driver>`; `doctor`, `run` and the root step refuse while `<builder>` lingers or `user@<uid>.service` runs, and the session unit keeps every session away from any user manager, the system bus and other processes: [06](06-safety.md#no-user-manager-no-system-bus-no-other-process-020-task-17)); its checkouts, in the persistent folders. The deploy keys, the signing key, the Claude Code token and the session token are root's (plan 3c), and reach only its sessions |

```bash
sudo factoryctl init accounts <build>             # makes both accounts, locks them, sets the group and lingering
# By hand instead (not adduser: it also adds a user to the group `users`, see reference/debian-notes.md):
# sudo useradd --create-home --home-dir <home> --shell /bin/bash --user-group <driver>
sudo usermod -p '!*' <driver>                     # no password can ever match
sudo loginctl enable-linger <driver>              # its services run without a login, survive logouts
sudo loginctl disable-linger <builder>            # new: the build user no longer lingers
sudo usermod -aG factoryctl-drivers <driver>      # the group the .deb creates
```

**`doctor` as root (Decided, the owner, 2026-11-24):** `<admin>` runs the full check with `sudo
factoryctl doctor <build>`. The root half reads what only root can (`/etc/shadow`, `sudo -l`,
`sshd -T`, the credential files, the build user's real home), then runs the driver user's checks
as `<driver>`, in a child with its uid, gid, groups and a clean environment. `<driver>` alone runs
the driver half, and one line names the checks that need root
([04](04-commands.md#factoryctl-doctor-build)).

It follows that no sudo rule is added for `doctor`: `<admin>`'s own sudo is used.

**Read access for the driver:** the driver reads `<builder>`'s checkouts and worktrees for the
tamper check, and never writes them. A POSIX ACL, set on the folder and as a default for new files.
Since 0.5.0 `sudo factoryctl init checkouts <build>` clones the repositories and sets these itself
([04](04-commands.md#factoryctl-init-checkouts-build)). What it sets, shown for checkouts in
`/home/<builder>/Projects`: search only (`x`) on the home and each folder above a checkout, then
read, and read by default for new files, on each checkout itself (`<checkout>`: the build's own, the
worktrees folder and each content repository's):

```bash
sudo -u <builder> setfacl -P -m u:<driver>:x /home/<builder>
sudo -u <builder> setfacl -P -m u:<driver>:x /home/<builder>/Projects
# for each <checkout> it clones or makes:
sudo -u <builder> setfacl -P -R -m u:<driver>:rX <checkout>
sudo -u <builder> setfacl -P -R -d -m u:<driver>:rX <checkout>
# for each <checkout> already there, the same with -n: setfacl -P -n -R …
```

On a checkout already there the two are `-n` (0.5.0, #156): `setfacl` keeps each mask, and the
mask is the group bits of a file's mode, so no mode changes and the root step's baseline (which
records the modes in each `.git`) holds. A recalculated mask changed the mode of a file git had
rewritten under the default ACL. A checkout just cloned or made has no baseline yet, and keeps the
recalculated mask, as do the search-only commands on the folders above.

**Only the checkouts, not `~/.claude/` (checked 2026-11-21).** A file created with mode `0600`, or
changed to it, cancels an ACL entry: the ACL's mask follows the file's group bits (`acl(5)`, and
tested: `user:<driver>:r-x  #effective:---`). Git writes files group-readable, so the checkouts are
readable; Claude Code writes `~/.claude.json` as `0600` and `~/.claude/plugins/` as `700`, so its
configuration is not. That is read by the session service's root step instead
([the session service](#the-session-service)); since plan 3c it is the root-owned template, which
the driver user can read too. `~/.gnupg` and `~/.ssh` get no ACL. When the driver
cannot read a file of a checkout, the tamper check fails and the build stops: it fails safe.

- Remove any `NOPASSWD` sudo rule for `<admin>` (cloud images ship one, in
  `/etc/sudoers.d/90-cloud-init-users`), and check with `visudo -c`.
- Optional: disable cloud-init after first boot (`/etc/cloud/cloud-init.disabled`) once the network
  config it wrote is confirmed to stand alone.
- Unattended upgrades on, **automatic reboot off**: a reboot stops the running session. The driver
  is to come back by itself (open question 12) and `factoryctl run` resumes from what was pushed,
  but a planned stop is still better than an unplanned one.

**Getting a shell as `<builder>` or `<driver>`:** `machinectl shell <builder>@` as `<admin>`, without
`sudo` (polkit asks for `<admin>`'s password). The package is `systemd-container`. Log out of a
`<builder>` shell before the next session: the driver refuses to start one while any `<builder>`
process runs ([06](06-safety.md#1-two-users-the-driver-and-the-sessions)). A login of the owner's as
`<builder>` (or any process of it) stops the build before the next session: log out first. **A
login as `<builder>` starts its user manager** (`user@<uid>.service`, through `pam_systemd`), which
`run` and the root step then refuse (`user_manager`, 0.2.0): never log in as `<builder>` while a
build runs, and after a login log out and end the manager with `sudo loginctl terminate-user
<builder>` (`doctor`'s `user manager` row shows when it still runs). Lingering for `<builder>` is
refused the same way (`sudo loginctl disable-linger <builder>`). *To verify* on the server, by
reading its PAM file only, never by trying: whether `sudo -u <builder>` (sudo-rs) opens a
`pam_systemd` session too (`grep -r pam_systemd /etc/pam.d/` and the `include` lines of
`/etc/pam.d/sudo`). In the test container (Ubuntu 26.04, 2026-12-02), `pam_systemd` is in
`common-session` (and `runuser-l`); `/etc/pam.d/sudo` includes `common-session-noninteractive`, which
does not have it, while `/etc/pam.d/sudo-i` and `/etc/pam.d/su` include `common-session`: so there
`sudo -u <builder>` would open no user manager, and `sudo -i -u <builder>` and `su <builder>` would
(whether sudo-rs uses `sudo-i` for `-i` is *to verify* too).
`hidepid` must not hide pid 1 from `<driver>`: the driver reads `/proc` to find `<builder>`'s
processes, and a check that cannot tell stops the build (`stray_process`).

## The session service

**Decided (question 17):** the driver starts each session through a socket-activated system service,
which runs `factoryctl session` as `<builder>`. The systemd 257 docs confirm the mechanisms
(`reference/systemd-notes.md`), and the units below were **tested** on 2026-11-21 in an Ubuntu 26.04
container running systemd 259 (the version Ubuntu 26.04 ships), with a stand-in for `factoryctl
session` (results in the table below), and again on 2026-11-24 with the real `factoryctl session`
under the units it renders (Ubuntu 26.04.1, systemd 259.9, `tests/container/run.sh`, results in
`reference/systemd-notes.md`). Each behaviour also has a test in factoryctl's own suite
([06](06-safety.md#tests)).

**One socket and one service per build.** The root fingerprint step must know which build it checks,
and it runs before `factoryctl session` has read the request, so the build comes from the unit
itself. The `.deb` creates the `factoryctl-drivers` group and ships reference copies of the templates in
`/usr/share/doc/factoryctl/examples/` ([08](08-distribution.md)); `init units` renders from the
templates compiled into the binary, not from those files; `factoryctl init units <build>` (plan 4b) writes the build's two
units, rendered from the config as `doctor` renders them, root-owned; the admin then runs
`daemon-reload` and enables the socket (printed by `setup`, plan 4c). **Decided (plan 3b build,
2026-11-23/24):** the templates are `packaging/systemd/factoryctl-session@.socket.in` and
`factoryctl-session@.service.in` in the source; those are source names only. The installed units are
named per build, as below, and the text below is what `src/units.rs` renders for a build (tested in
the container on 2026-11-24, with `<build>` `m39`):

```ini
# /etc/systemd/system/factoryctl-session-<build>.socket   (written by factoryctl init)
[Unit]
Description=factoryctl: start sessions of build <build> as <builder>

[Socket]
ListenStream=/run/factoryctl/session-<build>.sock
SocketUser=root
SocketGroup=factoryctl-drivers
# the default is 0666: set it
SocketMode=0660
# one service instance per connection
Accept=yes

[Install]
WantedBy=sockets.target
```

```ini
# /etc/systemd/system/factoryctl-session-<build>@.service   (written by factoryctl init)
[Unit]
Description=factoryctl session of build <build>
CollectMode=inactive-or-failed

[Service]
User=<builder>
Environment=FACTORYCTL_BUILD=<build>
# the system's tools alone: nothing of the home is on the PATH
Environment=PATH=/usr/local/bin:/usr/bin
# as root ("+"): fingerprint the build user's configuration, refuse on a change
ExecStartPre=+/usr/bin/factoryctl session --fingerprint
ExecStart=/usr/bin/factoryctl session
# as root ("+"), after the session's processes are stopped: the final advisory exit line
ExecStopPost=+/usr/bin/factoryctl session --report-exit
StandardInput=socket
StandardOutput=socket
StandardError=socket
# when the session ends, stop every process it started
KillMode=control-group
NoNewPrivileges=yes
PrivateTmp=yes
# System V and POSIX IPC of the session's own, removed when it ends; a private /dev, so its own
# /dev/shm (plan 4d, D8)
PrivateIPC=yes
RemoveIPC=yes
PrivateDevices=yes
# the whole system read-only, /home included; the session's home is its own empty tmpfs
ProtectSystem=strict
# this build's own managed settings, over the server's (0.2.0, Task 7)
BindReadOnlyPaths=/etc/factoryctl/claude-code/<build>:/etc/claude-code
# this build's own Claude Code ([sessions] claude_version), read-only over the package's program,
# so a nested claude is the same; no "-": a missing program stops the session (0.4.0, #86)
BindReadOnlyPaths=/opt/factoryctl/claude/<version>/usr/bin/claude:/usr/bin/claude
TemporaryFileSystem=/home/<builder>:mode=0700,uid=<builder uid>,gid=<builder gid>
# one line per [home] binds folder
BindPaths=/home/<builder>/Projects
# one line per [home] read_only_binds target: <source>:<target>
BindReadOnlyPaths=/opt/ms-playwright:/home/<builder>/ms-playwright
# one line per credential file, worked out from the config's deploy keys (docs/05, "[home]")
LoadCredential=claude-token:/etc/factoryctl/credentials/<build>/claude-token
LoadCredential=gh-token:/etc/factoryctl/credentials/<build>/gh-token
LoadCredential=signing-key:/etc/factoryctl/credentials/<build>/signing-key
LoadCredential=ssh-<host-alias>:/etc/factoryctl/credentials/<build>/ssh/<host-alias>
# only the binds are writable
ReadWritePaths=/home/<builder>/Projects
```

**The session's home in the unit (Decided, plan 3c; rendered by `src/units.rs`, tested in the
container on 2026-11-24).** The `PATH` holds no folder of the home, so a planted `git` or `claude`
is never found. Every value is checked before rendering, as below; a credential id is one of the
kinds the wrapper knows, `claude-token`, `gh-token`, `signing-key` or `ssh-<host-alias>`, the alias
`[A-Za-z0-9._-]+`, not starting with `.`, not a file ssh reads in `~/.ssh` by name (`id_rsa`, `id_ecdsa`, `id_ecdsa_sk`, `id_ed25519`, `id_ed25519_sk`, `id_dsa`, `config`,
`known_hosts`, `known_hosts2`, `authorized_keys`, `authorized_keys2`, `rc`, `environment`;
(**Decided**, plan 3c build, 2026-11-24)), the id at most 255 long, given once (`ssh-<host-alias>` loads
`ssh/<host-alias>`; an alias with capitals and dots, `github-Repo.x`, loaded); the session home's
owner must not be root. One `LoadCredential=` line per file, with these ids, not systemd's folder
form (which names each file `<id>_<file>`), so each credential is named explicitly.

`init units` reloads systemd when it writes a unit (0.5.0, #145); then `sudo systemctl enable --now
factoryctl-session-<build>.socket`.

**The values are checked before rendering** (**Decided**, plan 3b build), since systemd reads `%`,
`\`, quotes and whitespace in a unit file: the build name must be a valid build name; the build
user `[a-z_][a-z0-9_-]*`, at most 32 characters; the build user's home absolute, only letters,
digits and `. _ / -`, with no `..` component. Anything else is refused, naming the value. The units
hold no secret.

**The final exit line** (`ExecStopPost=+`, **Decided**, plan 3b build): `factoryctl session
--report-exit` runs as root after systemd has stopped the session's processes, and writes
`factoryctl: exit <n>` from `$EXIT_STATUS` when `$EXIT_CODE` is `exited` (a canonical 0 to 255),
else `exit -1` ([04](04-commands.md#factoryctl-session)). **Observed** on 2026-11-24 (Ubuntu
26.04.1, systemd 259.9): the line reaches the socket (with `ExecStopPost=` emptied by a drop-in,
the client got no exit line); after a session that exited 0 it saw `EXIT_CODE=exited
EXIT_STATUS=0 SERVICE_RESULT=success`; after a refusal by the root step only
`SERVICE_RESULT=exit-code`, so the line is `exit -1`, and the first line's refusal decides
(`reference/systemd-notes.md`).

**The driver's hang-up ends the session** (**Decided**, plan 4d, D3, the owner's ruling R4).
While `claude` runs, `factoryctl session` looks at its standard input, the connection to the
driver, every second. A hang-up (`POLLHUP`, `POLLRDHUP`, or readable with a peeked read of 0
bytes) sends `SIGTERM` to `claude`'s process group, which `claude` leads; the whole group, not
`claude` alone, then has 10 seconds to go (a `git` finishing its cleanup is not cut short), and
`SIGKILL` goes to the group only if members remain then; `KillMode=control-group` takes anything
that left the group. Bytes from the driver are no hang-up and are never read. **Fail safe:** a
socket the service cannot watch (the `epoll` set cannot be made, or waiting on it fails with
anything but `EINTR`) ends the session the same way, with a line on standard error (the socket)
saying so. Only a standard input that is not a socket is not watched, which happens in tests
alone (the unit always gives a socket). The driver hangs up on `stop
abort`, on `SIGTERM` or `SIGINT`, and when it dies, `kill -9` included, since the kernel closes
its end. It keeps its end open otherwise: a client that shuts its writing down after the request
has hung up. **Observed** on 2026-11-27 (Ubuntu 26.04.1, systemd 259.9): after `stop abort`,
`kill -9` and `SIGTERM` of the driver, no session unit and no process of the build user was left
within 1.2 seconds; the exit line's step ran after the driver had gone, without a panic
(`reference/systemd-notes.md`).

**Each session's own IPC and `/dev/shm`** (**Decided**, plan 4d, D8, question 30; the owner's
ruling R7). `PrivateIPC=yes` gives the session its own System V and POSIX message queue
namespace, `RemoveIPC=yes` removes the build user's IPC objects when it ends, and
`PrivateDevices=yes` a private `/dev` with its own `/dev/shm` (a tmpfs). R7 was to try
`PrivateDevices=yes` first and fall back to `TemporaryFileSystem=/dev/shm` if the session needed
something it removes; the container showed nothing broken, so it is kept. **Observed** on
2026-11-27: a file in `/dev/shm`, a POSIX message queue and a System V queue left by one session
were not seen by the next nor by the host; the stub `claude --version`, `/bin/sh`,
`/dev/urandom`, `/dev/zero` and `/dev/null` worked; the root step still saw the session's mounts.
Real Claude Code and Node under `PrivateDevices=yes`: *to verify* on the server.

**The root step** (`ExecStartPre=+`, **Decided**, question 22; the `+` prefix runs that command
with full privileges, without `User=` or `Group=`, while the other lines still run as `User=`:
*confirmed*). **Corrected (plan 3c build, 2026-11-24):** this said the `+` step also runs without
the unit's file-system namespacing, "*confirmed*". Observed under systemd 259, it does not apply
`PrivateTmp=`, `ProtectSystem=` or `ProtectHome=` to it, but **does** apply `TemporaryFileSystem=`,
`BindPaths=` and `BindReadOnlyPaths=`, despite its manual: the root step sees the session's mount
view, the tmpfs home with the binds, whose folders are the host's own
([06](06-safety.md#6-the-tamper-check-before-every-session),
[`reference/systemd-notes.md`](../reference/systemd-notes.md)). `factoryctl session --fingerprint`
reads the template and the persistent folders' repositories as root, compares them with the
baseline in `/var/lib/factoryctl/<build>/baseline.json`, writes the result to the socket for the
driver, and exits 3 on a change, so the session does not start
([06](06-safety.md#the-root-steps-decision)).
To accept a change, the owner runs `factoryctl accept config <build>`: the driver
leaves a request in its own state (which a session cannot write), and the root step records the new
baseline and prints what changed. It reads no network and runs nothing it reads.

| What it should give | Tested (2026-11-21, Ubuntu 26.04, systemd 259) |
|---|---|
| only `factoryctl-drivers` can connect, so a session (as `<builder>`) cannot start a session | the socket is `srw-rw---- root factoryctl-drivers`; a connection as `<builder>`: `Permission denied`; as `<driver>`: accepted |
| the owner's unread rulings reach `claude` whole, and only on its stdin (0.2.0, Task 16) | `tests/container/run.sh` (U1 to U3, R6): the stub `claude` prints the SHA-256 and length of its stdin, never its text: with a request carrying rulings (a newline, quotes, a request line, an exit line and non-ASCII among their texts), the hash and length of the rulings' JSON, and the prompt's rulings paragraph; without, an empty stdin and no paragraph; through the real driver (R6), the hash of the unread ruling's JSON, and `stop abort` still ends that session, leaving no process of `<builder>` |
| only the build's own driver user (or root, for `doctor`) is served (0.2.0, Task 16) | **2026-12-02**, Ubuntu 26.04, systemd 259.9, the unit with all its settings and a probe in place of `factoryctl`: `SO_PEERCRED` on the connection gave the connecting user's id (`<driver>`'s, a second driver user's, root's) in the root step (`ExecStartPre=+`, as root) and in the wrapper (as `<builder>`, its PID namespace's process 1; the peer's pid reads 0 there, being outside the namespace). In `tests/container/run.sh` (P1 to P3): another build's driver user in `factoryctl-drivers` is refused by the root step, with an accept request pending (it stays, the baseline is unchanged) and the stub never runs; root's `session` request is refused by the wrapper |
| the session starts from the service's environment, never the driver's (no token leaks) | the driver connected with a `DRIVER_TOKEN` in its own environment; the session saw none, and saw `HOME=/home/<builder>`, `USER`, `LOGNAME`, `SHELL` and the `PATH` the unit sets |
| every process a session leaves (`nohup`, `setsid`, a double fork) is stopped when it ends | the session started three such processes; none was left when it ended, nor its service instance |
| a session cannot leave its control group | writing its process id to the root cgroup's or `user.slice`'s `cgroup.procs`: `Permission denied` |
| a session cannot start a user service that outlives it | with no lingering and no login, `systemd-run --user` failed, and `user@<uid>.service` stayed inactive. **Not enough** (2026-12-01): a session could turn lingering on itself, or use a manager a login started; closed in 0.2.0 by the unit's three lines ([below](#no-user-manager-and-no-system-bus-in-a-session)) |
| the sandbox holds, and leaves the home writable | `/etc` and `/usr/local` not writable, `/home/<builder>` writable, `/var/lib/factoryctl/` not writable, a private `/tmp`. *Still to try with a real build*: .NET, Playwright, Claude Code and git under it (add `ReadWritePaths=` where they write) |
| the root step runs as root, outside the sandbox (`PrivateTmp=`, `ProtectSystem=`; the mounts of plan 3c do apply to it, above), and only it | the `ExecStartPre=+` step ran as `root` (uid 0), read a `0600` file of `<builder>`'s, wrote the baseline under `/var/lib/factoryctl/`, and saw the real `/tmp`; the session itself ran as `<builder>` |
| a refusing root step stops the session | the root step exited 3: its message reached the driver, the connection closed, and the session never started ("Control process exited, status=3") |
| a misconfigured unit fails closed | a service without `User=` runs as root (the documented default): `factoryctl session` refuses to run as any user but the build's `[accounts] build` user, and the socket is enabled only after `init` (in factoryctl's own tests) |

**Tested again on 2026-11-24 with the session's home of plan 3c** (`tests/container/run.sh`, 109 of
109 rows; `reference/systemd-notes.md`): nothing a session wrote outside `~/Projects` reached the
next session; the home was a tmpfs, `<builder>` `0700`; the binds writable, the read-only binds and
the pre-filled cache read-only; `/etc/factoryctl/credentials` unreadable by the session; a planted
`git` or `claude` never ran.

The container was privileged, with its own cgroup namespace; the server's own systemd and AppArmor
may differ in detail, so `doctor`'s "session service" check makes a test request on the server
itself.

### The root step's record

**Decided (the owner, 2026-12-17; 0.3.0, #94).** The root step writes each decision, for every
request on the socket (`session`, `update`, `doctor`), to factoryctl's own journal namespace
`factoryctl`, whose socket only root can write to: the official record of what it decided, which
neither the driver user nor a session can change. Where it and `driver.log` disagree about one, the
journal is right. To read it, as root:

```
sudo journalctl --namespace=factoryctl SYSLOG_IDENTIFIER=factoryctl-root
sudo journalctl --namespace=factoryctl FACTORYCTL_BUILD=<build> -o verbose
```

A plain `journalctl` does not show these entries. Each entry's `MESSAGE` is `<build>: <request>:
<decision>`, with the accepted entries (at most 20, then `and N more entries`, as the accepted line
names them) or the refusal's reason; its fields are `SYSLOG_IDENTIFIER=factoryctl-root`,
`FACTORYCTL_ENTRY` (an id of its own), `FACTORYCTL_BUILD`, `FACTORYCTL_REQUEST` (`session`,
`update`, `doctor`, or `unknown` when its line could not be peeked at within a second),
`FACTORYCTL_AREA` (a session's), `FACTORYCTL_DECISION` (`ready`, `accepted`, `refused`),
`FACTORYCTL_CHANGES` (an accept's count) and `PRIORITY` (6, or 4 for a refusal). Every value is
escaped as a control line is, so no name can add a field; there is no secret and no file content in
an entry (a build config refused is named, with the line or the key and the rule broken, never
quoted: [05](05-configuration.md#validation-proposed)).

The entry is sent as one datagram of journald's native protocol to
`/run/systemd/journal.factoryctl/socket`, never waiting; then `journalctl --namespace=factoryctl
--sync`, then a read of the entry by its id, read again every 100 ms while it is not there yet (at
most 40 reads); 5 seconds in all. The reads again are needed (#115): the namespace's journald is
socket-activated and stops about 30 seconds after going idle, so most entries start it again, and
on the server (2026-12-21) `--sync` once answered before the journald the entry had just started had
stored it; the entry was in the journal a moment later, but the single read had missed it and the
run stopped. Only an entry found with the same
message, under `factoryctl-root`, and with journald's own `_UID=0` counts as written. When it is
not, the reply starts with `factoryctl: unjournaled <why>` ([04](04-commands.md#factoryctl-session)),
and `stop_on_write_failure` in `/etc/factoryctl/factoryctl.toml` decides: `false`, the request goes
on and the driver writes `journal_missed`, notified once per session; `true`, the root step refuses
(`journal`), so the run stops before the session is counted. A refusal stays a refusal. A root step
that does not run as root writes nothing. *To verify on the server* (systemd 259): that the root
step reaches the namespace's socket and `journalctl --sync` under the session unit's mount view
(**seen on the server**, 2026-12-21: an entry per request, written and read back in 53 to 86 ms,
the whole root step about 1.1 s)
([`reference/systemd-notes.md`](../reference/systemd-notes.md#the-journal-namespace-factoryctl-facts-to-verify-on-the-server-030-94-ruling-r19)).

**Where it lives, and its limits (0.3.0, #94).** The namespace is set up once per server: the
package installs the socket's drop-in
(`/usr/lib/systemd/system/systemd-journald@factoryctl.socket.d/factoryctl.conf`: `SocketMode=0600`,
so only root writes to it, and `StopWhenUnneeded=no`, so it stays open) and one for the varlink
socket (`systemd-journald-varlink@factoryctl.socket.d/factoryctl.conf`: `SocketMode=0600`, 0.4.0,
#130), and `sudo factoryctl init
tool` ([04](04-commands.md#factoryctl-init-tool)) writes `/etc/systemd/journald@factoryctl.conf`,
reloads systemd (0.5.0, #145) and prints `sudo systemctl enable --now
systemd-journald@factoryctl.socket` (and `sudo systemctl restart systemd-journald@factoryctl.service`
when it already runs, since journald reads its settings when it starts). The journal is kept on
disk (`Storage=persistent`, in `/var/log/journal/<machine-id>.factoryctl/`). A namespace does **not**
follow the server's `journald.conf`, so `init tool` works its limits out:

- it reads the server's own settings, drop-ins included, with `systemd-analyze --no-pager
  cat-config systemd/journald.conf`, and takes the **stricter of each pair**: the smaller of
  `[journal] max_megabytes` and the server's `SystemMaxUse=` as `SystemMaxUse=`, the shorter of
  `[journal] keep_days` and the server's `MaxRetentionSec=` as `MaxRetentionSec=`. A limit set in
  one place only counts; one set in neither is left out;
- `SystemKeepFree=` is the server's (factoryctl has none of its own);
- `MaxFileSec=1day`: a new file each day. **systemd deletes whole files**, so an entry goes only with
  its file, and with one file a day an age is right to about a day;
- `SystemMaxFiles=` is worked out so the count of files is never the limit that binds (journald
  keeps 100 archived files by default, which with a file a day would cut a longer age short): the
  most files that fit in the size (or the 4 GiB default cap) at the smallest file, 512 KiB (*to
  verify*), or the age's days with today's file and nine rotated by size, whichever is more, plus
  two, and never below 100 (ruling R16);
- a server size of `0` (`SystemMaxUse=0`, `SystemKeepFree=0`) is not read as no limit (seen on
  systemd 259.9: `SystemMaxUse=0` keeps nothing): `init tool` stops and names it (ruling R18). In
  `factoryctl.toml`, `0` is refused for both `[journal]` limits: an age of `0` is systemd's "no
  limit", a size of `0` a limit of nothing (ruling R32);
- a line of the server's it cannot place in `[Journal]`, or a value it cannot read, stops it; it
  never counts as unset.

`init tool` shows each pair and its result before it writes. `doctor`'s `journal settings` row fails
when the file is missing or a drop-in for the namespace exists, and warns when the file differs from
what the server's limits and `factoryctl.toml` give now (the server's changed since): run `init tool`
again. Its `journal socket` row checks the sockets are root's `0600` (since 0.4.0 the varlink
socket too, when it is there), and `journal entry` warns when a
`doctor` request's entry was not written ([04](04-commands.md#factoryctl-doctor-build)). The facts still
to verify on the server's systemd are in
[`reference/systemd-notes.md`](../reference/systemd-notes.md#the-journal-namespace-factoryctl-facts-to-verify-on-the-server-030-94-ruling-r19).

### User namespaces stay restricted

From 0.2.0 the session unit has `RestrictNamespaces=~user`: a session, and everything it starts,
cannot make a user namespace. Without it, where an ordinary user can make one, a session can cover
`/etc/claude-code` (where its unit shows the build's own managed settings) with an empty folder of
its own, and a second `claude` started there would not see the managed settings, so it would run
without the guard (tried in a container with plain commands, 2026-11-30). The line closes this one
way; any code a session runs could still try another, so the users, the tokens, the gate and the
rulesets stay the main protection ([06](06-safety.md#the-other-ways-out-of-the-unit-re-checked-2026-12-02-020-task-7)).

**What cannot work in a session because of it:** anything that needs a user namespace, such as
Chromium's own sandbox (`--no-sandbox` is then needed), rootless containers and `bubblewrap`. There
is no way to allow them for one build; that would be a separate decision.

The server's own setting is a second layer, and stays. Ubuntu can restrict user namespaces for every
account. Check it on the server, as any user (it only reads):

```sh
sysctl kernel.apparmor_restrict_unprivileged_userns
```

A pass is `kernel.apparmor_restrict_unprivileged_userns = 1`; the build server shows `1` (2026-11-30).

- **If it is `0`,** find out what set it, and why, before changing anything. It is one setting for the
  whole server: `grep -rs apparmor_restrict_unprivileged_userns /etc/sysctl.conf /etc/sysctl.d /run/sysctl.d /usr/local/lib/sysctl.d /usr/lib/sysctl.d`.
- **If it does not exist,** this kernel does not have this restriction. Find out what else limits user
  namespaces there before running a build.
- **Never set it to `0` to make a program work,** such as Chromium's sandbox: that weakens every
  account.

`1` does not prove that the setting alone stops a cover: an AppArmor profile can still allow
namespaces to the programs it names (an `aa-exec` profile, a container manager such as LXD: *to verify* against Ubuntu's
own wording, which was not found on 2026-12-02; its announcement of 9 October 2023,
`https://ubuntu.com/blog/ubuntu-23-10-restricted-unprivileged-user-namespaces`, says "unprivileged
processes will only be able to create user namespaces if they are confined"). With the
unit's line it no longer decides this one way (the unit's own text is compared by `doctor`'s `units`
row). *To verify* on the server, in a real session. No `doctor` row reads the setting.
`factoryctl setup` prints the check at the start of its step "The session units" (0.2.0).

### No user manager and no system bus in a session

From 0.2.0 the session unit has `TemporaryFileSystem=/run/user:ro`, `InaccessiblePaths=-/run/dbus` and
`PrivatePIDs=yes`, always: a session sees no user's runtime folder, no system bus and no process
outside its unit ([06](06-safety.md#no-user-manager-no-system-bus-no-other-process-020-task-17)).
Without them a session could turn its own lingering on over the system bus, or reach a user manager
a login started, and start a process outside its unit that outlives it (tested 2026-12-01).
`factoryctl session` is the session's process 1: it handles `SIGTERM`, `SIGINT` and `SIGHUP`, and
reaps the orphans given to it.

**What cannot work in a session because of it:** `loginctl`, `systemctl --user`, `busctl`, desktop
notifications, and anything else that needs the system bus or a user manager; `ps` shows only the
session's own processes. git, gh, ssh and gpg do not need them.

**On the server:** never log in as `<builder>` while a build runs, and do not let it linger
([Accounts](#accounts)); `doctor`'s `user manager` row checks both.

**Abstract sockets** are not files: the unit's lines do not hide them, and a session shares the
server's network namespace, so it can reach any listening abstract socket. *To verify* on the
server, read-only, as the admin: `ss -xl | grep ' @'` lists them; none should belong to a service a
session could use to start a process (a user manager's, or a desktop session's).

### Why the user is fixed per service

**Decided (2026-11-23).** Each session service's user is a setting of the service: its unit's
`User=`, written by `init` from the root-owned config's `[accounts] build` user. The driver's request never
names a user: `session <build> <area>` sent to a build's socket always runs as that build's build
user. A second user (a reviewer role in v2, [`TODO/v2/`](../TODO/v2/2026-11-23-v2-plan.md)) would get a
socket and a service of its own, with its own `User=`; the driver chooses the role by which socket it
opens, and each socket's group and mode decide who may open it.

The other way was considered and not chosen: **the driver names the user in its request**
(`session <build> <area> <user>`) to one service, which must then be able to become any of those
users. In practice that service runs as root and switches to the requested user itself, after
checking the request against an allow list.

| | The user in the request (not chosen) | The user fixed per service (chosen) |
|---|---|---|
| **Who decides the user** | the driver, while running; the service checks it | the root-owned config, at `init`; nothing while running |
| **What a faulty or compromised driver can do** | ask for any user on the allow list; a mistake in the list or its check gives it more | open only the sockets its group may open; each runs as one fixed user |
| **Code running as root** | a long-running root process that reads the driver's requests and switches users itself | none of factoryctl's beyond the short `ExecStartPre=+` fingerprint step; systemd switches the user, as for any service |
| **Adding a role (v2)** | a user added to the allow list | a socket and a service for that user, which `setup` prints and `doctor` checks |
| **Units** | one socket and service | one pair per user (in v1, still one per build) |
| **Checking it** | reading the code and its allow list | `systemctl cat` shows which user each socket runs as |

Fixing the user keeps root code to the least, and makes "which user runs this" a fact anyone can
read in the unit files rather than a decision made while running, in line with the rest of the
design, where safety comes from a fixed setup rather than checks inside a program. The cost is one
more socket and service per role, written once by `setup` and unchanged during a run.

### The session's home and its credentials

**Decided (plan 3c, 2026-11-24).** Each session starts in an empty home filled from a root-owned
template, so nothing it writes there outlives it ([06](06-safety.md#the-sessions-home-plan-3c)).
**Decided (the owner, 2026-11-26, plan 4b):** `init credentials` makes the credentials folders and
lists the files to put there, never writing a token; `init settings <build>` writes the build's own
managed settings, before the units (0.2.0: the socket never opens before the settings exist);
`init units` writes the units. `setup` (plan 4c) prints the rest, in order: the template's first
`stage config` and `accept config`, the groups, the driver user's read access and lingering,
`safe.bareRepository`, denying cron and `at`, the tokens, and enabling the socket. **0.5.0:** the
checkouts are one command (`init checkouts`, #143), `init units` and `init tool` reload systemd
(#145), `stage config` seeds a new build's template (#144) and `setup` prints the rulesets (#146);
the order is in [08](08-distribution.md#installing-a-build). **Decided (plan 4c build):** `factoryctl setup <build>` prints them, in order
([04](04-commands.md#factoryctl-setup-build)); the container test runs the printed commands for a
fresh build:

| Path | Owner and mode | Holds |
|---|---|---|
| `/etc/factoryctl/templates/<build>/` | root; folders `0755`, files `0644` (`0755` where executable) | the template: a home folder's contents, no secret ([06](06-safety.md#the-template-and-its-checks)); changed through `stage config` and `accept config` |
| `/etc/factoryctl/credentials/<build>/` | root:`factoryctl-drivers` `0710` (the driver user opens a file by its name, never lists the folder; **Decided**, D10, the owner, 2026-11-26), files `0600` root | `claude-token` (a long-lived token from `claude setup-token`); `gh-token` (the session token); `signing-key` (the commit signing key, ASCII-armoured, no passphrase); `ssh/<host-alias>`, one deploy key per repository, named as the template's `.ssh/config` names it (`IdentityFile ~/.ssh/<host-alias>`); the alias is written with its repository in the config, `[build] deploy_key` and each `[content_repositories]` entry's `deploy_key` (0.3.0) |
| `/usr/bin/claude` | root, not writable by group or others, its folders too | Claude Code from Anthropic's `claude-code` apt package, a tested version pinned with `=<version>` and held (`setup`'s step 7, [below](#claude-code)), root-owned outside the home; the package does not update itself |
| toolchains and pre-filled caches (for example `/opt/ms-playwright`, `/var/cache/factoryctl/<build>/nuget/`) | root, read-only to sessions; the Playwright folder and everything in it root's and not writable by group or others, checked at every session and by `doctor` | Playwright's browsers named by `[home] playwright_browsers_path`, which the session's unit sets as `PLAYWRIGHT_BROWSERS_PATH` (**Decided** (the owner, 2026-12-02)); copied in when the server cannot download them ([below](#playwrights-browsers-when-the-server-cannot-download-them), **Decided (owner, 2026-12-16, 0.2.2)**); others found through the template's settings, or bound in by `[home] read_only_binds` ([05](05-configuration.md#home)) |

- **The login is a long-lived token** (`claude setup-token`), never Claude Code's rotating login:
  nothing about the login lives in the home. Claude Code's authentication page says the command
  makes "a one-year OAuth token" (read 2026-12-01); the owner renews it, and `doctor`'s root half
  warns when the token file is older than 330 days, its age standing in for its expiry (plan 4a,
  ruling R8). `doctor` cannot tell a working token from a cancelled one (below).
- **The tools are checked on every session:** `/usr/bin/claude`, `/usr/bin/git`,
  `/usr/bin/ssh`, `/usr/bin/gh`, `/usr/bin/gpg` and `/usr/bin/sh`, and every folder up to `/`, are
  root-owned and not writable by group or others (on Ubuntu 26.04 `/usr/local` and `/usr/local/bin`
  are `root:root 0755`, as the container test's C2 check observed in `ubuntu:26.04`,
  [systemd notes](../reference/systemd-notes.md); that an older Debian makes them `2775 root:staff`,
  which would be refused, is *to verify*). `/usr/bin/sh`, not
  `/bin/sh`: on a merged-`/usr` system `/bin` is a link.
- **What a session gets:** the deploy keys in `~/.ssh/<host-alias>` (`0600`), the signing key
  imported into `~/.gnupg` from standard input, and the two tokens in `claude`'s environment only
  (`CLAUDE_CODE_OAUTH_TOKEN`, `GH_TOKEN`). **A session can read its tokens and keys:** gh runs under
  `claude`'s Bash tool, which passes its environment on. The tokens belong to machine accounts with
  narrow permissions ([06](06-safety.md#10-the-accounts)).
- **The build user's real home** stays, for interactive logins and setup; no session sees it.
  `doctor`'s root half warns when it holds Claude Code or git configuration that differs from the
  template (`real home`, plan 4a).

#### Playwright's browsers when the server cannot download them

**Decided (owner, 2026-12-16, 0.2.2)**, issue #59. Playwright's own installer is the first route. When
the server cannot download (on 2026-12-14 `cdn.playwright.dev` answered the build server HTTP 403,
"not available in your location"), the second route is to download them on another machine and copy
them in. It is the route that worked on 2026-12-14, and `doctor`'s `playwright browsers` row then
passed:

1. **On another machine, with the build project's own Playwright installer,** at the same Playwright
   version as the project (1.65.1 for the test build), into an empty folder named by
   `PLAYWRIGHT_BROWSERS_PATH`. For a headless build it downloads `chromium_headless_shell-<rev>` and
   `ffmpeg-<rev>`.
2. **Check the folder:** no symbolic link in it leads outside it (`find <folder> -type l` and read each
   target), and the shell runs: `<shell> --version`. For Playwright 1.65.1 `<shell>` is
   `<folder>/chromium_headless_shell-<rev>/chrome-headless-shell-linux64/chrome-headless-shell`; the
   path depends on the Playwright version, so otherwise find it with
   `find <folder> -name chrome-headless-shell -type f`.
3. **Pack it, copy it and compare:** `tar -C <folder> -czf <archive> .`, copy `<archive>` to the
   server, and compare `sha256sum <archive>` on both sides.
4. **On the server, root's throughout:**
   ```
   sudo mkdir -p <path>
   sudo tar -C <path> --no-same-owner -xzf <archive>
   sudo chown -R root:root <path>
   sudo chmod -R go-w <path>
   ```
   `<path>` is `[home] playwright_browsers_path`.
5. **Its libraries:** `ldd <shell> | grep 'not found'` prints nothing, `<shell>` now under `<path>`
   (for Playwright 1.65.1,
   `<path>/chromium_headless_shell-<rev>/chrome-headless-shell-linux64/chrome-headless-shell`; otherwise
   `find <path> -name chrome-headless-shell -type f`). A line it prints names a system library to install with apt.
6. **`sudo factoryctl doctor <build>`:** the `playwright browsers` row passes.

Playwright's installer also writes a `.links` folder beside the browsers. It holds plain files, not
symbolic links, each naming a project that installed them, so a copied one may name the other
machine's paths. Removing it before the `tar` is the owner's choice; whether Playwright needs it on
the server is *to verify*. A Playwright update in the project needs a new copy, the same way.

## SSH

**Decided (the owner, 2026-11-28): only `<driver>` has SSH.** This is about logins to the server
(sshd) only; a session's git over SSH to GitHub, with its deploy keys, does not change.

| Who | From | Needs |
|---|---|---|
| `<admin>` | anywhere | key, then password, then TOTP code |
| `<driver>` | `localhost` only | its own key, listed in a **root-owned** file under `/etc/ssh/authorized_keys/` (the owner's terminal for the build: herdr, `watch`, `log follow`, `scp`) |
| `<builder>` | **none** | not in `AllowUsers`, no key file. Maintenance goes through `machinectl shell <builder>@` from the admin, never while a build runs, and log out after: a login starts the build user's user manager, which stops the next session (`user_manager`; end it with `sudo loginctl terminate-user <builder>`). Nothing needs a login: `claude setup-token` runs on any machine, and checkouts and keys are set up with `sudo -u` from the admin |

Why the build user has none: a login left open as `<builder>` stops the build (`factoryctl`
refuses to start a session while any of its processes runs), and nothing needs it. This departs
from the first design, which gave both accounts SSH from `localhost`.

On a **new server**, `/etc/ssh/sshd_config.d/` holds three files (sshd keeps the **first** value it
reads, so prefixes matter):

```
# 04-<driver>-local.conf  (must sort before 05)
Match User <driver> Address 127.0.0.1,::1
    AuthorizedKeysFile /etc/ssh/authorized_keys/%u
    AuthenticationMethods publickey
    KbdInteractiveAuthentication no
    PasswordAuthentication no
    AllowTcpForwarding no
    X11Forwarding no

# 05-mfa.conf
UsePAM yes
KbdInteractiveAuthentication yes
AuthenticationMethods publickey,keyboard-interactive

# 10-allow-users.conf
AllowUsers <admin> <driver>@127.0.0.1 <driver>@::1
```

**A server that already has SSH settings** (one `vps-setup` set up has the same three files, for its
own build account, and its `04` file is named after that account, so the names cannot be assumed):
**edit them as `setup`'s step 5 says, with `sudoedit`**; nothing is written by a generated command
(**Decided**, the owner, 2026-12-01, decision 3). The step first looks (`ls` of the folder, a `grep`
for `Match`, `AllowUsers` and `DenyUsers`, and `sshd -T -C` for `<builder>`), keeps a copy in
`/root/ssh-before-<build>/` (never over an older one) and prints the line that puts it back; then add
`<driver>` to the local block's `Match User` line, add `<driver>@127.0.0.1 <driver>@::1` to
`AllowUsers` (or add `AllowUsers <admin> <driver>@127.0.0.1 <driver>@::1`, your own login first, if
there is none, in `10-allow-users.conf`, never after a `Match` line), and in the same edit remove the build user wherever it is named, and a line or
block left with no name. Never touch `05-mfa.conf` or the admin's entry. An account still used by
M39 or an older build keeps its SSH, and its key file, until that build has finished. Check the admin is still let in
(`sshd -T -C user=<admin>,…`), then `sudo sshd -t && sudo systemctl reload ssh`, and test a new
login before closing the old one.

- **TOTP:** `libpam-oath` with a root-owned `/etc/users.oath`; in `/etc/pam.d/sshd`, after
  `@include common-auth`: `auth required pam_oath.so usersfile=/etc/users.oath window=2 digits=6`.
  Keep the Base32 secret in a password manager: it is the recovery.
- **The root-owned key files** mean nothing running as `<builder>` (an agent) can add a key and
  open a way in.
- Check with `sudo sshd -T -C user=<builder>,addr=127.0.0.1,host=localhost`: no `allowusers` entry
  may name `<builder>`. `doctor`'s `ssh` row fails unless the build user is provably turned away
  ([04](04-commands.md#factoryctl-doctor-build)). Test from a new terminal before closing the old session.

**From the laptop:** `<driver>` is reached by jumping through `<admin>`:

```
Host <host-alias>
  HostName <host>
  Port <port>
  User <admin>
  IdentityFile ~/.ssh/<admin-key>
  ControlMaster auto
  ControlPath ~/.ssh/cm-%r@%h:%p
  ControlPersist 4h

Host <host-alias>-driver
  HostName 127.0.0.1
  Port <port>
  User <driver>
  ProxyJump <host-alias>
  IdentityFile ~/.ssh/<driver-key>
  IdentitiesOnly yes
  HostKeyAlias [<host>]:<port>
  AddKeysToAgent 4h
  ControlMaster auto
  ControlPath ~/.ssh/cm-%r@%h:%p
  ControlPersist 4h
```

One `ssh <host-alias>-driver true` asks for the password, the code and the key's passphrase, and
then everything (terminals, herdr) reuses the connection for four hours. **Gotcha:** some
terminals (Warp) define their own `ssh` shell function; use `command ssh` in aliases.

## A terminal that survives disconnects

**With factoryctl, the multiplexer moves to `<driver>`,** since the driver runs there and
`<builder>` no longer lingers. The driver runs as a systemd user service of `<driver>` when started with `factoryctl run
background` (**Decided**, question 12), so the terminal is only for following and steering it:
`log follow`, `watch text`, `status`, `stop`. `run foreground` keeps M39's way, for debugging.

The driver's user unit, shipped by the package as `/usr/lib/systemd/user/factoryctl-driver@.service`:

```ini
[Unit]
Description=factoryctl driver of build %i

[Service]
Type=simple
Environment=FACTORYCTL_MODE=background
ExecStart=/usr/bin/factoryctl run foreground %i
Restart=no

[Install]
WantedBy=default.target
```

`factoryctl run background <build>` runs the checks in the terminal, then
`systemctl --user enable --now factoryctl-driver@<build>.service`; the driver disables the unit when
it ends, whatever the reason. `systemctl --user` needs `<driver>`'s runtime folder
(`/run/user/<uid>`): run it from `<driver>`'s own session (`machinectl shell <driver>@`), or with
`XDG_RUNTIME_DIR=/run/user/<uid>` set (*to verify* under `sudo -u <driver>`).

The M39 build ran in **herdr**, whose server (`herdr-core serve`) ran as `<builder>` under
lingering, started at boot by a user service; with factoryctl the same setup runs as `<driver>`. Laptop clients attach through the jump above; a
client disconnecting (sleep, timeout) leaves the server, its panes and the build running. Any
multiplexer run as `<driver>` under lingering works the same way (tmux, for instance). Check that
the server's cgroup is under `user@<uid>.service`, not a `session-N.scope`.

No multiplexer runs as `<builder>`: its socket can type into its panes, so a session that could
open it could act in the driver's terminal ([06](06-safety.md#1-two-users-the-driver-and-the-sessions)).
To show running areas as herdr agents, a herdr adapter reads `factoryctl events`
([04](04-commands.md#integrations)).

## GitHub access

| What | How | Why |
|---|---|---|
| **Git over SSH, one deploy key per repository** | since plan 3c, `/etc/factoryctl/credentials/<build>/ssh/<alias>` (root `0600`), placed at `~/.ssh/<alias>` in each session; registered on that repository with write access; an SSH host alias `<alias>` per key, in the template's `.ssh/config`. **Decided (the owner, 2026-11-26; moved in 0.3.0, Decided (owner, 2026-12-17, 0.3.0)):** the alias is the one the repository's own `deploy_key` names: `[build] deploy_key` for the build's repository, and `deploy_key` in each `[content_repositories]` table for the others ([05](05-configuration.md#build)); `[home] deploy_keys` is gone from format 3. `github-<repo>` is only an example, and `doctor`'s `deploy key <repo>` row connects through the configured alias | a leaked key reaches one repository |
| **URL rewriting** | `url."git@<alias>:<org>/<repo>".insteadOf` for the `https://`, `git@` and `ssh://` forms, in the template's `.gitconfig` | submodules (whose `.gitmodules` use https) fetch and push through the right key |
| **GitHub's host keys** | taken from `https://api.github.com/meta` into the template's `.ssh/known_hosts` (ssh may add more keys to a session's copy, which vanishes) | not trusted on first use |
| **The session token** (`<builder>`'s `gh`; since plan 3c the credential `gh-token`, given to `claude` as `GH_TOKEN`) | fine-grained, the build's repositories only; Issues and Pull requests: read and write; Contents and Metadata: read. **Cannot merge** (merging needs Contents write: *confirmed*). No Administration, Secrets, Actions or Environments at all. [The full list](#the-two-tokens-permissions) | issues, comments, labels, opening PRs, reading checks |
| **The driver token** (`<driver>`'s `gh`) | fine-grained, the build's repositories only; Contents, Issues and Pull requests: read and write; Metadata: read (it covers the branch rules and rulesets: *confirmed*); **read-only** Administration, Secrets, Actions and Environments (**Decided**, question 21; Environments since 0.4.0, #124). [The full list](#the-two-tokens-permissions) | merges, the `built` label and comment, creating the integration branch; `doctor`'s checks of interaction limits (Administration), secrets (Secrets, names only) and environments (Actions; their secrets, names only, Environments) |
| **Neither token** | **write** on Administration, Workflows, Secrets, Actions or Environments, or any organisation permission | a token that can change rulesets or secrets would undo the rest. A token cannot report its own permissions (*confirmed*), so this is a setup step to follow, not something `doctor` can prove |
| **Organisation approval** | an organisation can require its owners to approve a fine-grained token, by default (*confirmed*); until then the token reads public resources only | approve both tokens before the first run |
| **`gh` uses SSH for git** | `git_protocol: ssh` in the template's gh configuration | git operations go through the deploy keys, never the token |
| **Secrets in environments only** | in every repository the build pushes to, secrets live in environments whose selected deployment rules are each one of: the base branch (`main`); a tag pattern, when that repository has the active tag ruleset on all tags; the integration branch, when the environment's only required reviewer is `[gate] owner` (**Decided (owner, 2026-12-17, 0.3.0)**, issue #68). No repository-level secrets. `doctor`'s `environments` row checks it, naming the environment, the rule found and the rule wanted | a workflow file pushed to an area branch runs without reaching them ([06](06-safety.md#8-secrets-stay-out-of-the-sessions-reach)) |
| **Rulesets** | `main` and the integration branch: pull request, required checks, block force pushes, **block deletion**; a **tag ruleset** blocking tag creation, update and deletion, with **no bypass** (#117: a write deploy key counts as the repository admin role, so a ruleset the admin role may bypass does not hold against the sessions' keys); since 0.3.0 (#96), on the build's own repository, a ruleset on the area branches (`[areas] branch` with `{area}` as `*`, e.g. `refs/heads/<build>-area-*`), enforcement active, no bypass at all (#117), that **blocks force pushes and nothing else** | the deploy keys can push anything a ruleset does not stop; on area branches, a force push could rewrite an area's work before the gate sees it, while a deletion rule would keep GitHub from deleting a merged area's branch and a required pull request or checks would stop the sessions' own pushes |
| **Interaction limits** | the repository's interactions limited to collaborators while a build runs, for six months (the longest; limits expire, *confirmed*), renewed before they end (`doctor` warns a month ahead) | sessions read issue comments ([06](06-safety.md#9-comments-from-strangers)) |

The M39 clone script (`clone-consultologist-repos.sh`) did the keys, aliases, rewriting and cloning
for ten repositories, and printed the REST calls that register each key. `factoryctl setup <build>` prints the
same steps (plan 4c, step 9 for the clones, step 8 for the keys and registering them, step 15 for the repository settings, the
rulesets as `gh api -X POST` commands since 0.5.0, #146); the script stays the reference for what M39 did. Since 0.5.0 (#143)
step 9 is the one command `sudo factoryctl init checkouts <build>`, which clones, sets each origin and gives the driver its read access.

**Each clone's origin uses its deploy-key alias** (**Decided (owner, 2026-12-15, 0.2.1)**, issue #46).
`git clone git@github.com:<repo>.git` leaves the origin on `github.com`, but `doctor`'s `remote` row expects
`git@<alias>:<repo>.git`. So `init checkouts` (0.5.0; 0.4.0 printed the commands) runs, after each clone,
`git -C <checkout> remote set-url origin git@<alias>:<repo>.git` as the build user.

**The build's own checkout is cloned on `base_branch`** (**Decided (owner, 2026-12-16, 0.2.2)**, issue #53). A
plain `git clone` leaves the checkout on the remote's default branch, which need not be the base branch. The checkout must be on the base branch
because the tamper check compares it with the base branch on GitHub, and the update before each session (0.3.0; housekeeping
until then) fast-forwards it only when it is on the base branch (a session branches from `origin/<integration>`, runbook step 3). So `init checkouts` runs `git clone --branch <base_branch> git@github.com:<repo>.git <checkout>`
for the build's own repository (the content repositories are cloned as they are), and `doctor`'s `checkout branch`
row reads `<checkout>/.git/HEAD` as data and fails when the checkout is on another branch or detached, naming
`git -C <checkout> switch <base_branch>`.

**"Automatically delete head branches" may be on** (Settings, General, Pull Requests;
`delete_branch_on_merge`) (**Decided (owner, 2026-12-16, 0.2.2)**, issue #61; the integration branch
**Decided (owner, 2026-12-17, 0.3.0)**, issue #73). Area branches are then deleted after the gate
merges them, and nothing needs them afterwards: every read of an area's branch comes before its
merge, and the "built" check finds the merged pull request by its head's name (`merged_area_pr` in
`github::area`: `pulls?state=closed&head=<owner>:<branch>`), which still finds it when the branch is
gone (checked on GitHub on 2026-12-15: a merged pull request found by the name of its deleted
branch, whose ref answers 404). `status` already shows a built area without a branch as normal.
**The integration branch is kept** when the owner merges it into the base branch, **because** the
branch ruleset's `deletion` rule covers it, which `run`'s check 9 and `doctor`'s `rulesets` row
already require. Verified on 2026-12-16 on the test build (factoryctl 0.2.2, recorded on #61): with
the setting on, the gate merged an area's pull request and GitHub deleted the area's branch, the
"built" check still found the area and the run ended `built`; then the integration branch's pull
request into the base branch merged, and the integration branch was kept. The base branch's own
`deletion` rule keeps it in the same way when it is the head of the owner's pull request into the
integration branch ([03](03-build-model.md#bringing-the-base-branch-into-the-integration-branch);
the same rule, though that merge was not the one run on the test build). That is why the rule
matters: without it GitHub would delete the integration branch on that merge, an open area pull
request into it would be closed or moved to another base (which one is *to verify*), and `run` would
recreate the branch from the base branch (check 7) but not the pull request. No `deletion` rule may
cover the area branches, or GitHub could not delete a merged area's branch.

**The area branches' ruleset** (**Decided (the owner, 2026-12-17)**, issue #96). `setup` prints it in
the build's own repository step, its pattern worked out from `[areas] branch`; `doctor`'s `area
branches` row reads, for the branch of each area still to build, `GET repos/<repo>/rules/branches/<branch>`
and each rule's ruleset (`GET repos/<repo>/rulesets/<id>`), as the `rulesets` row does: a `✗` without an
active `non_fast_forward` (naming the pattern to add), with an active `pull_request`,
`required_status_checks`, `update` or `creation` rule, or with someone else allowed to bypass it; a `!`
with `deletion` (GitHub then keeps each merged area's branch), or when the token's answer has no
`bypass_actors`. `run` does not refuse to start without it. *To verify* on the server (ruling F27):
the answer of `rules/branches/<branch>` for a branch that does not exist yet (not run here); whether only active rulesets'
rules are listed (an `evaluate` ruleset's were not, 2026-11-23, [GitHub notes](../reference/github-notes.md));
and, with a deploy key, that a force push to an area branch is refused, a normal push works, and
GitHub still deletes the branch after the merge.

### The two tokens' permissions

Both are fine-grained tokens of a machine account, never the owner's (question 25). For each:
the resource owner is the organisation, repository access is **Only select repositories** with
only the build's repositories (its content repositories too), and there is an expiry date. With
several builds installed (0.4.0), **each build has its own two tokens**, limited to its own
repositories: two builds never share a repository, so one build's driver token cannot merge in
another's ([above](#accounts); documented, not checked).

| Permission | Session token | Driver token | Why |
|---|---|---|---|
| **Contents** | read-only | **read and write** | merging needs write, so only the driver can merge; sessions push through the deploy keys |
| **Issues** | read and write | read and write | issues, comments, labels |
| **Pull requests** | read and write | read and write | opening pull requests (sessions); the driver's work on them |
| **Metadata** | read-only | read-only | GitHub adds it to every token; it covers the branch rules and rulesets |
| **Administration** | none | read-only | `doctor` reads the workflow permissions; the interaction limits need it too, but see below |
| **Secrets** | none | read-only | `doctor` lists secrets (names only) |
| **Actions** | none | read-only | `doctor` lists environments |
| **Environments** | none | read-only | `doctor` lists each environment's secrets (names only) |
| **Workflows** | none | none | neither token may change a workflow |
| **Checks** | not offered | not offered | see below |
| **Any other repository permission** | none | none | this includes Commit statuses, which is not a substitute for Checks |
| **Any organisation permission** | none | none | |

**Decided (owner, 2026-12-15, 0.2.1):** Administration: read no longer lets a driver token whose account has only the Write role read the workflow permissions or the interaction limits (GitHub answers 403, 2026-12-14), so the owner checks both by hand; `doctor` shows each as a `!`, not a `✗`.

**Environments** (**Decided (the owner, 2026-12-22, 0.4.0)**, issue #124): listing an environment's
secrets needs it. With it, the driver token of an account with the Write role got `200 OK`
(checked by the owner on the test repository, 2026-12-22). Without it, GitHub answers 403
("Resource not accessible by personal access token"), and `doctor`'s `environments` row is a `!`
for that environment, naming the permission and the check by hand. Every other error stays a `✗`.

**Checks:** GitHub's form for a fine-grained token has no such permission (seen on 2026-11-29:
searching "Checks" under **Add permissions** gives "No items available"). The gate reads check
runs (`GET /repos/<owner>/<repo>/commits/<sha>/check-runs`). On a public repository that request
answered `200` with no login (2026-11-29). The real driver token read it too,
with no Checks permission, and `test success` was in the list (2026-11-29, test build
`fctest-sandbox`). `setup` 0.2.0 asks for no Checks permission. *To verify:* whether any
fine-grained token can read the check runs of a **private** repository.

**Interaction limits:** GitHub lists both `GET .../interaction-limits` and
`GET .../actions/permissions/workflow` under Administration: read. With the approved driver token
of an account with the **Write** role, the second answered and the first gave **403** (2026-11-29);
the owner's login could read it. *To verify:* whether the account's role is the cause. Never give
the account Admin or Maintain for this: check the limits with the owner's login. `doctor` 0.1.0
showed the 403 as a `✗`; since 0.2.0 that 403 (its message contains "Resource not accessible by
personal access token", compared ignoring case) is a `!` naming the owner's login and the request to
run by hand, and saying that `doctor` cannot warn before the limit ends, so the owner notes the date.
Every other error stays a `✗`.

## Signing

`<builder>` signs every commit with a GPG key of its own (AI attribution in commit messages is
allowed for this key only, by the owner's choice). `commit.gpgsign true` and `user.signingkey` in
the template's `.gitconfig`; since plan 3c the key is the credential `signing-key` (ASCII-armoured,
no passphrase), imported into each session's fresh `~/.gnupg` (tested with GnuPG 2.4.8: imported
unattended, commits signed). The key's public half is added to the owner's GitHub account. **Note
the key's expiry date**: an expired key stops every commit, and so the build.

## Claude Code

- **Installed from Anthropic's `claude-code` apt package, pinned and held** (**Decided**, the
  owner, 2026-11-28; tested versions only, 2026-12-01, 0.2.0): `setup`'s step 7 adds Anthropic's
  key (installed only once it is checked to be that one key) and the **stable** channel's line,
  then `sudo apt install claude-code=<apt version>` of the newest version `factoryctl version`
  lists, and `sudo apt-mark hold claude-code`. The package puts the compiled binary at
  `/usr/bin/claude`, root's, and does not update itself. **Never run `apt install claude-code` or
  `apt upgrade claude-code` without `=<version>`:** naming a held package, with or without
  `=<version>`, changes it after one question and drops the hold, while a plain `apt upgrade`
  leaves it (seen in a container, apt 3.2.1, 2026-12-03,
  [notes](../reference/claude-code-notes.md)); after any deliberate change, hold it again with
  `sudo apt-mark hold claude-code`. A newer Claude Code runs only
  with a factoryctl release that lists it. Remove a copy left at `/usr/local/bin/claude` by 0.1.0's
  step (since 0.4.0 `doctor`'s `tools` row fails on it): the session's `PATH` finds it first.
  `/usr/bin/claude` stays for whoever else uses the server, and must be there: each build's
  session unit binds its own version over it, and systemd would make a missing one.
- **A version per build, unpacked under `/opt/factoryctl/claude/` (Decided, the owner, 2026-12-22,
  0.4.0, #86, choices 4 to 6).** Each build names its version, `[sessions] claude_version`
  ([05](05-configuration.md#sessions)), one this factoryctl lists. Each version is unpacked from
  Anthropic's package into `/opt/factoryctl/claude/<version>/`, root's and not writable by group or
  others; the package (2.1.330-1, read on the server on 2026-12-25) holds one program,
  `usr/bin/claude`, a single file and no link, and its copyright file. `setup <build>`'s step 7
  prints the commands, one block per version, naming the builds that use it (the build's own, then
  every other installed build's): `apt-get download claude-code=<apt version>` in a temporary
  folder (apt checks the repository's signature as for `apt install`), `dpkg-deb -x`, a copy into
  `/opt/factoryctl/claude/<version>/`, `chown -R root:root`, `chmod -R go-w`, the program `0755`.
  Each build's session unit binds `/opt/factoryctl/claude/<version>/usr/bin/claude` read-only over
  `/usr/bin/claude` ([the unit](#the-session-service)), so every `claude` a session runs, by name
  or by path, a nested one too, is the build's (seen in the container with a stand-in program, and
  on the server, fctest area 21, 2026-12-27: the session's `claude --version` gave 2.1.330,
  `touch /usr/bin/claude` failed with `Read-only file system`, and `claude update` said updates are
  disabled; a nested `claude` there could not sign in, so none runs, [06](06-safety.md#4-the-guard-factoryctl-guard-a-claude-code-hook)). `run`, the driver before every session and `doctor` run the build's program
  for its version (only once it is root's along its whole path), and the wrapper runs `/usr/bin/claude
  --version` inside the unit; any other version, a tested one too, is refused, naming
  `factoryctl setup <build>`. Two builds may run different versions, one at a time.
- **Changing a build's version** is a config edit, the new version unpacked, then `sudo factoryctl
  init units <build>` (which reloads systemd, 0.5.0), **between runs, before the next `run`**
  (between areas is best: each `session_started` names the version, so the logs show where it
  changed). A unit left for the old version is found by `doctor`'s `units` row, and by the
  wrapper's version check at the next session, which then counts as a failed session rather than
  a clean stop.
- **Other accounts:** an account the admin uses by hand, such as a planning account for attended
  sessions, is not managed by factoryctl, and the tested-versions rule does not apply to it: it
  keeps the package's `/usr/bin/claude`, or runs an unpacked version by its full path,
  `/opt/factoryctl/claude/<version>/usr/bin/claude`. Change the package's version only when nothing
  uses it.
- **Logged in with the subscription,** through a long-lived token from `claude setup-token` in the
  credentials folder (since plan 3c, [above](#the-sessions-home-and-its-credentials)), given to
  `claude` as `CLAUDE_CODE_OAUTH_TOKEN`. With it, Claude Code 2.1.333 (the stand-in, 2026-12-01)
  answers `claude auth status` with `"loggedIn": true, "authMethod": "oauth_token",
  "apiProvider": "firstParty"`, exit 0, and with no token `"loggedIn": false, "authMethod":
  "none"`, exit 1; `doctor`'s `claude login` passes only the first (**Decided**, 0.2.0, Task 12;
  [04](04-commands.md#factoryctl-session)). 2.1.330, the version factoryctl is tested with,
  answers the same with a fake token against a stand-in (`tests/claude-api/`), and `claude login`
  passed with the owner's real token in the container (row 13, 2026-12-03); the server's own run is
  *to verify*. The answer was the same for a token
  the server refused or had revoked: a pass says a token is set and is the right kind, not that the
  account accepts it. `claude -p` draws from the same plan limits as interactive use.
- **No other login, provider or server** (**Decided**, 0.2.0, Task 12, review C6): `authMethod`
  `oauth_token` alone does not prove the token is factoryctl's (with `ANTHROPIC_AUTH_TOKEN` or
  `ANTHROPIC_BASE_URL` set, a session used those and `auth status` said the same). The session's
  unit sets none of `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_BASE_URL`,
  `CLAUDE_CODE_USE_BEDROCK`, `CLAUDE_CODE_USE_VERTEX` or `CLAUDE_CODE_USE_FOUNDRY` (only
  `FACTORYCTL_BUILD`, `PATH` and, when configured, `PLAYWRIGHT_BROWSERS_PATH`), and the wrapper
  passes `claude` that environment with its two tokens set; the managed settings allow no other
  `env` name (Task 7); the template's Claude Code settings hold only reviewed keys
  ([06](06-safety.md#the-template-and-its-checks)); `--bare`, which by the plan does not read
  `CLAUDE_CODE_OAUTH_TOKEN` (*to verify*), is refused in `claude_args`. In `-p` mode
  `ANTHROPIC_API_KEY` always takes precedence and moves billing to the API.
- **The model** is set in the template's `.claude/settings.json`, the only user settings file
  sessions read besides the managed settings, and since 0.2.0 the only key that file may hold.
  Sessions run with `--setting-sources user`, so the checkout's own `.claude/settings.json`
  (project settings) is not read, and `**/.claude/` is a protected path besides
  ([06](06-safety.md)).
- **Managed settings, one set per build (0.2.0, Task 7):**
  `/etc/factoryctl/claude-code/<build>/managed-settings.json`, root `0644` in a root `0755` folder
  that holds nothing else, mounted by the build's session unit read-only over `/etc/claude-code`
  (the path Claude Code reads, *confirmed*), so only that build's sessions see it. The server's own
  `/etc/claude-code/managed-settings.json` is untouched and unseen by sessions. A 0.1.0 server
  whose file there still holds the guard's hook: `doctor`'s `old settings` row says so, and the
  admin removes factoryctl's keys by hand, keeping their own. The file holds the guard's hook for
  every tool, with a short `timeout`, and `allowManagedHooksOnly`, `forceRemoteSettingsRefresh`
  (Claude Code does not start without the organisation's settings, Task 13), the runbook's
  plugins force-enabled in `enabledPlugins`, auto memory off (`autoMemoryEnabled: false`),
  `syncClaudeAiPlugins: false`, the claude.ai connectors off (`disableClaudeAiConnectors: true`),
  only the runbook's MCP servers (`allowManagedMcpServersOnly` with `allowedMcpServers`), the
  `permissions.deny` rules, and `DISABLE_AUTOUPDATER=1` and `DISABLE_UPDATES=1` in `env`, and only
  those reviewed keys. `factoryctl init settings <build>` writes it
  ([guard-hook.md](guard-hook.md#other-managed-keys)); `permissions.deny` is not one of the
  reviewed keys.
- **Only read-only MCP servers (Proposed):** the managed `allowedMcpServers` names only servers in
  the guard's `MCP_READ_SERVERS` (`github`). The guard allows a listed server's tools whose names
  start `get_`, `list_` or `search_`, which is safe only for a server whose tools so named only
  read. `doctor` checks it.
- **Git ignores bare repositories it is not pointed at (Proposed):** `safe.bareRepository=explicit`
  in the root-owned system git config, `/etc/gitconfig`. A session could shape a folder inside a
  worktree as a bare repository (`HEAD`, `config`, `objects/`, `refs/`), so that git run inside it
  reads that folder's config; the guard cannot recognise every such shape. With the setting, git
  uses a bare repository only when named with `--git-dir` or `GIT_DIR`, which the guard refuses,
  as it refuses setting `safe.bareRepository` (**tested** on git 2.47.3, 2026-11-23: refused from
  the system config, honoured with `GIT_DIR`, ignored in the repository's own config). `doctor`
  checks it. Since plan 3c it is the second line of defence: the root step refuses a bare
  repository or a git dir by names in the persistent folders
  ([06](06-safety.md#the-repositories-in-the-persistent-folders)).
- **Auto-update off:** `DISABLE_AUTOUPDATER=1` (*confirmed*; an environment variable, not a setting,
  so it goes in the managed settings' `env`) stops Claude Code's background updates, and plugins'
  too. A Claude Code update mid-build can change the hook's event format, so updating is a step
  between builds, followed by `factoryctl doctor`; since 0.2.0 only the Claude Code versions
  this factoryctl was tested with run, and since 0.4.0 each build's own: any other is refused by
  `run` and `doctor`, before every session and inside the unit, naming `factoryctl setup <build>`
  (`accept claude-version` is off,
  [04](04-commands.md#factoryctl-accept-claude-version-build)). Managed `requiredMinimumVersion` and
  `requiredMaximumVersion` can also pin the version Claude Code agrees to start with (**Proposed**:
  pin to the version factoryctl was tested with). Claude Code installed from a package manager does
  not update itself (*confirmed*). **Before a version is added to the tested list,** run
  `tests/claude-api/run.sh <its claude binary>` (0.2.0, Task 11): it checks, against a stand-in for
  the service with no network and a fake token, that the version still ends its sessions the way
  factoryctl reads them; a failed row is a change to look at before the version goes on the list.
- **Plugins:** the runbook's skills must be installed and enabled in the template (M39:
  superpowers). An update is a deliberate step between runs: `factoryctl stage config <build>`, the
  update made in the staged copy, then `factoryctl accept config <build>`
  ([06](06-safety.md#6-the-tamper-check-before-every-session)).
- **Trust:** accepted once in the checkout. Since plan 3c a session's `~/.claude.json` is the
  template's, so the trust is recorded there (`projects.<checkout>.hasTrustDialogAccepted`,
  setup's template step); whether a `-p` session needs it in the checkout is *to verify* with a
  real `claude` (the container test's row 13). Since 0.4.0 (#121) sessions start in the area's
  worktree, `<worktrees>/<area branch>`, which the update before each session makes or refreshes,
  and that needs no entry: the server test (fctest area 21, 2026-12-27, Claude Code 2.1.330) ran a
  `-p` session in a worktree no entry trusted, and it worked as usual.
  `projects.<worktrees>.hasTrustDialogAccepted` stays allowed in the template.
- **Usage limits:** a session that hits a limit ends (it does not wait, unlike interactive mode:
  factoryctl does not set `CLAUDE_CODE_RETRY_WATCHDOG`, [06](06-safety.md#failed-sessions-and-the-cap-on-waiting)).
  **Decided (0.2.0, Task 11):** factoryctl waits until 2 minutes after the reset Claude Code gives
  (or the fallback, `max(wait_minutes, 15)` minutes) and tries again; a short session that did no
  work is not counted. Outages are waited out the same way, and sign-in failures once. All of it is
  charged to the area's cap, `limit_wait_hours` (`192`, 8 days, covers a weekly limit). The owner
  is told when a wait starts (`session_wait_started`, until when) and `status` shows it; `stop
  session` and `stop abort` act within a minute. What to do for each stop:

  | The run ended | What it means | What to do |
  |---|---|---|
  | exit 4, `wait_used_up` | the area waited on limits, outages (Claude's, and from 0.2.0, Task 15, GitHub's: `session_wait_started` with `why` `github`) and sign-in retries for all of `limit_wait_hours`, across runs | look at the account's usage and the service's status; then raise `limit_wait_hours`, or `factoryctl grant wait <build> <area> --hours <n>`, and run again |
  | exit 3, `claude_account`, `authentication_failed` | two sign-in failures in a row: the token was refused | a new token from `claude setup-token`, saved as the build's `claude-token` credential (each session loads it again), then run again |
  | exit 3, `claude_account`, `oauth_org_not_allowed`, `account_on_hold`, `billing_error`, `credits_required` | the Claude account refused the session | the Claude account: its organisation's settings, its standing, its billing or credits |
  | exit 3, `claude_account`, `model_not_found` | the model is not available to the account | the model named in the template's settings or in `sessions.claude_args` |
  | exit 3, `claude_account`, `cloud_credential_error` | the session tried a cloud provider | remove the provider's settings: a session should not use one at all |
  | exit 3, `github_error` | a GitHub read or write that kept failing and is not an outage: a refused login, an answer that cannot be read, a merge refused as a login (`rejected`), or a PR found merged with a head the gate did not approve | the driver token (`factoryctl doctor <build>`) and GitHub's status; the PR, if one is named; then run again |
  | exit 3, `session_login` | the check after a session found a login or key of the sessions' refused or failed, or could not tell three times (the detail names the rows) | `factoryctl doctor <build>`; put right what it names (a new token or key in the build's credentials, docs/07's credentials); then run again: the check is made first |
  | exit 3, `merge_refused` | GitHub refused the gate's merge of the same head twice (its message in the detail) | the PR and the branch's rules on GitHub; then run again |
  | exit 3, `session_failing` | three quick failures in a row that named nothing (all counted) | the session logs (`factoryctl watch`) and the `doctor` checks the detail names; the rest of the area's sessions are kept |

  A new run tries at once: no reset time is kept between runs, so a limit fixed early (more usage
  bought) is used at once, and one still there costs one slice of the cap, not a session.

## Notifications

A required choice in each build's config (`[notify] method`): an ntfy topic, subscribed to on a
phone, for stops, blocks and merges; or none, on purpose.

## Known limits of the M39 server

- **Playwright's browser download is refused** from the server's region. The browser suite runs
  there (the runbook's step 6, through the same `run-e2e.sh` as CI, since Consultologist-Blazor
  #1518), with the browsers copied from the laptop (`copy-playwright-browsers.sh` in `vps-setup`).
  Since plan 3c the copy is root-owned outside the home (for example `/opt/ms-playwright`); since
  0.2.0 `[home] playwright_browsers_path` names it and the session's unit sets
  `PLAYWRIGHT_BROWSERS_PATH` (**Decided** (the owner, 2026-12-02); never the template's settings). The copy must be root's
  throughout (`sudo chown -R root:root`, `sudo chmod -R go-w`): the root step and `doctor`'s
  `playwright browsers` row refuse anything in it a session could change. A Playwright update needs a new
  copy; `doctor` checks the browser is present (`[doctor] checks`). How to copy them in, step by step:
  [Playwright's browsers when the server cannot download them](#playwrights-browsers-when-the-server-cannot-download-them)
  (**Decided (owner, 2026-12-16, 0.2.2)**, #59).
