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
`with`, `on`, `enable`, `1`. The list follows apt-pkg's `StringToBool` (from the source, not run on
a server): *to verify* on the server with `apt-config dump` and each spelling.
