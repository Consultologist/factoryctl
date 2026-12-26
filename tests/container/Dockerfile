# The session service under systemd: an Ubuntu 26.04 container running systemd, with the real
# factoryctl binary, a root-owned config for build m39, the units factoryctl renders, the tools a
# session runs (git, ssh, gh, gpg) and a root-owned stub claude (the build's, and the package's). An ssh server on localhost stands
# in for GitHub. Built and run by tests/container/run.sh (see README.md); the build context is the
# folder run.sh assembles: factoryctl, m39.toml, factoryctl-session-m39.socket,
# factoryctl-session-m39@.service, claude-stub, claude-stub-host; the tool's own config is written here. Also built
# by home-probe.sh, with placeholders.
FROM ubuntu:26.04

# polkitd, libpam-systemd and dbus-user-session as on the server (0.2.0, Task 17): polkit lets any
# user turn its own lingering on, and a login (PAM) starts the user's manager, with its own bus.
RUN apt-get update -qq \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
      systemd systemd-sysv dbus procps socat git ca-certificates gnupg openssh-client \
      openssh-server gh sudo sudo-rs cron at acl adduser \
      polkitd libpam-systemd dbus-user-session >/dev/null \
 && rm -rf /var/lib/apt/lists/*

# The accounts: the build user, the driver user and the group that may open the socket; and
# `git`, the ssh server's account holding the bare repositories (GitHub's stand-in), with
# git-shell as its shell and a password field that is not "locked" (sshd refuses those).
RUN groupadd factoryctl-drivers \
 && useradd -m -s /bin/bash builder \
 && useradd -m -s /bin/bash -G factoryctl-drivers driver \
 && echo /usr/bin/git-shell >> /etc/shells \
 && useradd -m -s /usr/bin/git-shell git \
 && usermod -p '*' git \
 && systemctl enable ssh.socket

# The binary and the root-owned config.
COPY factoryctl /usr/bin/factoryctl
COPY m39.toml /etc/factoryctl/builds/m39.toml
# The tool's own config (0.3.0, #94), as `init tool` writes it: without it the root step refuses
# every session. After the apt layer, so that layer stays cached.
COPY <<'EOF' /etc/factoryctl/factoryctl.toml
format = 1

[logs]
keep_days = 90
max_megabytes = 1024

[journal]
keep_days = 365
max_megabytes = 64
stop_on_write_failure = false

[sessions]
effort = "high"
EOF
RUN chown root:root /usr/bin/factoryctl /etc/factoryctl/builds/m39.toml \
      /etc/factoryctl/factoryctl.toml \
 && chmod 0755 /usr/bin/factoryctl \
 && chmod 0644 /etc/factoryctl/builds/m39.toml /etc/factoryctl/factoryctl.toml

# The units, under docs/07's names, and the socket enabled.
COPY factoryctl-session-m39.socket factoryctl-session-m39@.service /etc/systemd/system/
RUN chmod 0644 /etc/systemd/system/factoryctl-session-m39* \
 && systemctl enable factoryctl-session-m39.socket

# The stub claude (claude-stub.rs, compiled), root-owned: the build's own program where setup
# unpacks it, /opt/factoryctl/claude/2.1.330/usr/bin/claude (the package's one program, as Step 0
# read 2.1.330-1 on the server), which the session unit binds over /usr/bin/claude (0.4.0, #86);
# and at /usr/bin/claude, the package's place, a stub that says 2.1.200, so a session that sees
# 2.1.330 there saw the bind.
COPY claude-stub /opt/factoryctl/claude/2.1.330/usr/bin/claude
COPY claude-stub-host /usr/bin/claude
RUN chown -R root:root /opt/factoryctl /usr/bin/claude \
 && chmod -R go-w /opt/factoryctl \
 && chmod 0755 /usr/bin/claude /opt/factoryctl/claude/2.1.330/usr/bin/claude

# The build user's real home, which a session must never see: a configuration of its own, and a
# planted `claude` and `git` early on a PATH, each of which would leave a mark in ~/Projects if it
# ever ran. ~/Projects (the persistent folder) is filled by run.sh.
COPY --chown=builder:builder <<'EOF' /home/builder/.gitconfig
[user]
	name = Builder
	email = builder@example.invalid
[init]
	defaultBranch = main
EOF
RUN su builder -c 'set -e; umask 022; cd; mkdir -p .claude .local/bin Projects; \
      printf "{\"real-home\": true}\n" > .claude/settings.json; \
      for t in claude git; do \
        printf "#!/bin/sh\ntouch /home/builder/Projects/planted-ran-real-home-%s\nexit 1\n" "$t" > .local/bin/$t; \
        chmod 0755 .local/bin/$t; \
      done'

STOPSIGNAL SIGRTMIN+3
CMD ["/sbin/init"]
