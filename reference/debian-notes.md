# Debian and Ubuntu notes

Facts the account steps rely on. Checked 2026-11-27 in the test container (Ubuntu 26.04,
`tests/container/`), with adduser 3.153ubuntu1 and passwd 1:4.17.4-2ubuntu3 (`useradd`).

## adduser puts a new user in the group `users`

- adduser 3.153: `adduser --disabled-password --gecos "" --home /home/x1 x1` made
  `uid=1005(x1) gid=1005(x1) groups=1005(x1),100(users)`; a second user was in `users` too, so the
  two shared a group. `/etc/adduser.conf` there has `USERGROUPS=yes` (the default, commented out)
  and `USERS_GID`/`USERS_GROUP` unset (default group `users`).
- Why: adduser's `NEWS.Debian` for 3.124 (clarified in 3.130): with `USERGROUPS=yes` a new regular
  user gets its own group as primary and is added to `users` as a supplementary group, the group
  named by `USERS_GROUP` / `USERS_GID` in `/etc/adduser.conf`. Debian 13's adduser 3.152 says the
  same (read on the laptop).
- So `factoryctl init accounts` does not use `adduser`. It uses `/usr/sbin/useradd
  --create-home --home-dir <home> --shell /bin/bash --user-group <user>` (flags checked against
  `useradd --help` in the container), which adds no supplementary group. `init accounts` never
  removes a user from a group (docs/04, D11).
- Result in the container: both new accounts are in their own group only (`id -nG`), and
  `doctor`'s `groups` row passes. A configuration that adds extra groups to new users is caught by
  the check `init accounts` runs after making the accounts.
- `--gecos` is deprecated in adduser; `useradd` is not given a comment, so the question does not
  arise.

## `Unattended-Upgrade::Automatic-Reboot` spellings (plan 4d, Task 9)

`doctor`'s `automatic reboot` row warns on any value apt reads as true, case ignored: `yes`, `true`,
`with`, `on`, `enable`, `1`. The list follows apt-pkg's `StringToBool`.

Checked on the build server on 2026-11-27 (Ubuntu 26.04.1 LTS, apt 3.2.1ubuntu0.1, unattended-upgrades
2.12ubuntu9), without root and without changing the server: each value was written to a scratch
file and read with `apt-config -c <file> shell R Unattended-Upgrade::Automatic-Reboot/b`, which
prints the value as apt's boolean.

| Value | apt reads it as |
|---|---|
| `true`, `True`, `TRUE`, `yes`, `on`, `with`, `enable`, `1` | true |
| `false`, `no`, `off`, `0`, `maybe`, `2`, `-1`, `""`, `" yes"`, `"Yes "` | false |

So the row's list is exact: case is ignored, any other word or number is false, and a value with
spaces around it is false (the row does not trim either, so it agrees). The server sets no
`Automatic-Reboot` key.

## A group added to a user whose processes run (plan 4d, final review)

`init accounts` adds an existing driver user to `factoryctl-drivers` with `usermod -aG`, which
edits `/etc/group` only. A process's supplementary groups are set when it starts (`initgroups`
at login, or by systemd when it starts `user@<uid>.service`), so the driver user's processes that
already run, its user manager among them (kept running by lingering), are not in the group until
they start again; `doctor`, which reads `/etc/group`, passes all the same, and `run` then fails
with `EACCES` on the credentials folders and the session socket. `init accounts` prints the step
after such a change, and `run`'s `EACCES` message on a credential names it: log the driver user
out of every session and in again, or `sudo systemctl restart user@$(id -u <driver>).service`.

*To verify* on the server (Ubuntu 26.04): that a lingering user manager keeps its groups after
`usermod -aG` (read `Groups:` in `/proc/<its pid>/status`), and that the restart gives it the
group. Not checked in the container of `tests/container/run.sh`: tried on 2026-11-27, its
`user@<uid>.service` does not start there (the control process fails), so there was no manager to
read.
