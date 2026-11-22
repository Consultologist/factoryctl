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

