# The session service under systemd, in a container

What only systemd can show about `factoryctl session`: the root step (`ExecStartPre=+`) refusing or
accepting, the session running as the build user, the final exit line from `ExecStopPost=+`
reaching the socket, the socket's permissions, and no process left behind. It runs the real
release binary and the units `factoryctl` renders (`src/units.rs`), in an Ubuntu 26.04 container
running systemd, privileged, with its own cgroup namespace (as in `reference/systemd-notes.md`).
It is not part of `cargo test`.

## How to run

```sh
tests/container/run.sh
```

It needs Docker and the Rust toolchain. It builds the release binary, renders the two units with a
throwaway program that calls `factoryctl::units` (built under `target/container-render/`), builds
the image `factoryctl-session-test` from `Dockerfile`, starts it, and checks each row. Every row
prints `PASS` or `FAIL`, and every connection prints the raw lines it received (indented, after
`|`). It exits 1 if any row fails, and removes its container either way. A run takes about a
minute and a half, half a minute of it the request-deadline row.

If `docker` fails on a missing credential helper, point it at an empty configuration folder:

```sh
mkdir -p /tmp/docker-empty && DOCKER_CONFIG=/tmp/docker-empty tests/container/run.sh
```

## What is in the container

- users `builder` (the build user) and `driver` (in the group `factoryctl-drivers`);
- `/usr/bin/factoryctl`, the release binary; `/etc/factoryctl/builds/m39.toml`, root-owned, written
  by `run.sh` (placeholders only, `notify.method = "none"`);
- `/etc/systemd/system/factoryctl-session-m39.socket` and `factoryctl-session-m39@.service`, as
  `factoryctl` renders them, under the names `docs/07-build-server.md` gives; the socket enabled;
- the build user's configuration: `~/.claude/settings.json`, `~/.claude/rules/`, a `~/.gitconfig`
  holding only keys `factoryctl` allows, and the checkout `~/Projects/m39` (one commit, no remote,
  so housekeeping's fetch fails and says so);
- a stub `claude` in `~builder/.local/bin` (on the unit's `PATH`): it prints two stream-json lines
  (the first with its uid, user and folder), counts its runs in `~builder/stub-runs.log`, leaves a
  `setsid sleep` behind, and exits with the code in `/etc/stub-claude-exit` (0 when absent).

During the rows, a drop-in adds a second `ExecStopPost=+` that writes the environment systemd gives
it to `/run/stoppost-env`, so the rows can check `EXIT_CODE`, `EXIT_STATUS` and `SERVICE_RESULT`
after a refusal and after a session.

Connections are made with `socat` as `driver` (or `builder`), sending the exact request line
`session m39 00`; the accept request is written by the real `factoryctl accept config m39`, run as
`driver`. Nothing reaches the network but the image's package installation.
