# The session service under systemd: an Ubuntu 26.04 container running systemd, with the real
# factoryctl binary, a root-owned config for build m39 and the units factoryctl renders.
# Built and run by tests/container/run.sh (see README.md); the build context is the folder
# run.sh assembles: factoryctl, m39.toml, factoryctl-session-m39.socket,
# factoryctl-session-m39@.service.
FROM ubuntu:26.04

RUN apt-get update -qq \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
      systemd systemd-sysv dbus procps socat git ca-certificates >/dev/null \
 && rm -rf /var/lib/apt/lists/*

# The accounts: the build user, the driver user and the group that may open the socket.
RUN groupadd factoryctl-drivers \
 && useradd -m -s /bin/bash builder \
 && useradd -m -s /bin/bash -G factoryctl-drivers driver

# The binary and the root-owned config.
COPY factoryctl /usr/bin/factoryctl
COPY m39.toml /etc/factoryctl/builds/m39.toml
RUN chown root:root /usr/bin/factoryctl /etc/factoryctl/builds/m39.toml \
 && chmod 0755 /usr/bin/factoryctl && chmod 0644 /etc/factoryctl/builds/m39.toml

# The units, under docs/07's names, and the socket enabled.
COPY factoryctl-session-m39.socket factoryctl-session-m39@.service /etc/systemd/system/
RUN chmod 0644 /etc/systemd/system/factoryctl-session-m39* \
 && systemctl enable factoryctl-session-m39.socket

# The stub claude, on the build user's PATH (~/.local/bin, as the unit sets it). It prints two
# stream-json lines (the first says who and where it runs), counts its runs in
# ~/stub-runs.log, leaves a process behind (to show the unit stops it), and exits with the code
# in /etc/stub-claude-exit (0 when absent).
COPY --chmod=0755 <<'EOF' /home/builder/.local/bin/claude
#!/bin/sh
code=$(cat /etc/stub-claude-exit 2>/dev/null || echo 0)
setsid sleep 300 &
echo "run uid=$(id -u) stray=$!" >> "$HOME/stub-runs.log"
printf '{"type":"system","subtype":"init","uid":%s,"user":"%s","cwd":"%s"}\n' "$(id -u)" "$(id -un)" "$PWD"
printf '{"type":"result","subtype":"success","is_error":false,"result":"stub"}\n'
exit "$code"
EOF

# The build user's configuration: a settings file, a rules folder, a git config holding only
# keys factoryctl allows, and the checkout (a git repository with one commit, no remote).
COPY --chown=builder:builder <<'EOF' /home/builder/.gitconfig
[user]
	name = Builder
	email = builder@example.invalid
[init]
	defaultBranch = main
EOF
RUN chown -R builder:builder /home/builder \
 && su builder -c 'set -e; umask 022; cd; \
      mkdir -p .claude/rules Projects/m39; \
      printf "{}\n" > .claude/settings.json; \
      cd Projects/m39; git init -q; \
      printf "m39\n" > README.md; git add README.md; git commit -q -m "First commit"'

STOPSIGNAL SIGRTMIN+3
CMD ["/sbin/init"]
