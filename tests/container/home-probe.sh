#!/usr/bin/env bash
# HISTORICAL: Task 1's probe of the mounts (plan 3c, 2026-11-24), kept as the evidence for the
# design. Its read-only bind target `~/.cache/ro` is now refused by the config (every bind and
# read-only target must be a folder directly in the home, not starting with `.`; ruling F1), so it
# renders its own unit by hand and no longer matches a config factoryctl accepts. The current test
# is run.sh.
#
# The per-session home's mounts under systemd, probed (plan 3c, Task 1). Standalone: no factoryctl
# code. Builds tests/container/Dockerfile with placeholder files where it expects factoryctl's
# binary, config and units, starts it privileged with its own cgroup namespace, installs a
# hand-written socket-activated unit for user builder (an empty private home from
# TemporaryFileSystem=, binds, credentials), makes connections, then starts one oneshot unit per
# file-system setting to show which apply to an `ExecStartPre=+` step, and checks each row, printing
# PASS or FAIL and the raw lines each connection received. Exits 1 on any FAIL.
# Not part of `cargo test`. Needs Docker; see README.md.
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
IMAGE=factoryctl-home-probe
NAME=factoryctl-home-probe-$$
SOCK=/run/home-probe.sock
WORK=$(mktemp -d)
FAILS=0
PASSES=0

cleanup() {
    docker rm -f "$NAME" >/dev/null 2>&1 || true
    rm -rf "$WORK"
}
trap cleanup EXIT

say() { printf '%s\n' "$*"; }
pass() { PASSES=$((PASSES + 1)); say "PASS  $*"; }
fail() { FAILS=$((FAILS + 1)); say "FAIL  $*"; }
check() { # check <row> <condition…>: PASS when the condition holds
    local row=$1
    shift
    if "$@"; then pass "$row"; else fail "$row"; fi
}
in_c() { docker exec "$NAME" "$@"; }
as_root() { docker exec "$NAME" sh -c "$1"; }

# ---------------------------------------------------------------------------------------------
say "== building the image (placeholders for factoryctl's files)"
CTX=$WORK/ctx
mkdir -p "$CTX"
printf '#!/bin/sh\necho "placeholder: not factoryctl" >&2\nexit 1\n' >"$CTX/factoryctl"
printf '# placeholder: the home probe uses no factoryctl config\n' >"$CTX/m39.toml"
printf '[Socket]\nListenStream=/run/factoryctl/placeholder.sock\nAccept=yes\nSocketMode=0600\n\n[Install]\nWantedBy=sockets.target\n' \
    >"$CTX/factoryctl-session-m39.socket"
printf '[Service]\nExecStart=/bin/false\nStandardInput=socket\n' >"$CTX/factoryctl-session-m39@.service"
printf '# placeholder: the home probe uses no factoryctl config\n' >"$CTX/par.toml"
sed 's/placeholder.sock/placeholder-par.sock/' "$CTX/factoryctl-session-m39.socket" >"$CTX/factoryctl-session-par.socket"
cp "$CTX/factoryctl-session-m39@.service" "$CTX/factoryctl-session-par@.service"
printf 'placeholder: not the stub claude\n' >"$CTX/claude-stub"
printf 'placeholder: not the stub claude\n' >"$CTX/claude-stub-test"
printf 'placeholder: not the stub claude\n' >"$CTX/claude-stub-host"
docker build --quiet -t "$IMAGE" -f "$HERE/Dockerfile" "$CTX" >/dev/null

say "== starting systemd in the container"
docker run -d --name "$NAME" --privileged --cgroupns=private "$IMAGE" >/dev/null
for _ in $(seq 1 60); do
    state=$(in_c systemctl is-system-running 2>/dev/null || true)
    case $state in running | degraded) break ;; esac
    sleep 1
done
say "versions: $(in_c sh -c '. /etc/os-release; echo "$PRETTY_NAME"'); $(in_c systemctl --version | head -1)"
say "image: $(docker image inspect --format '{{.Id}}' "$IMAGE"); base: $(docker image inspect --format '{{.Id}}' ubuntu:26.04)"
say "system state: $state"

# The Dockerfile leaves ~/Projects empty for run.sh's clones; the probe needs a folder in it.
docker exec -u builder "$NAME" mkdir -p /home/builder/Projects/m39

BUID=$(in_c id -u builder)
BGID=$(in_c id -g builder)

# ---------------------------------------------------------------------------------------------
say "== setting up: the read-only source, the credentials, the root-owned claude, the unit"

# The read-only bind's source, owned by builder, so that only the read-only bind can refuse the
# session a write (row 4); a control write by builder outside any unit shows the source writable.
as_root 'mkdir -p /opt/probe-ro && printf "read-only content\n" > /opt/probe-ro/file && chmod 0755 /opt/probe-ro && chmod 0644 /opt/probe-ro/file && chown -R builder:builder /opt/probe-ro'
if docker exec -u builder "$NAME" touch /opt/probe-ro/control 2>/dev/null; then ro_control="writable by builder"; else ro_control="not writable by builder"; fi
say "   /opt/probe-ro outside the unit: $ro_control"

# The credentials folder: root 0700, files 0600, placeholder values only.
as_root 'set -e; umask 077; mkdir -p /etc/factoryctl/credentials/m39/ssh;
    printf "placeholder-claude-token\n" > /etc/factoryctl/credentials/m39/claude-token;
    printf "placeholder-ssh-key-one\n" > /etc/factoryctl/credentials/m39/ssh/example-one;
    printf "placeholder-ssh-key-two\n" > /etc/factoryctl/credentials/m39/ssh/example-two;
    chmod 0700 /etc/factoryctl/credentials /etc/factoryctl/credentials/m39 /etc/factoryctl/credentials/m39/ssh;
    chmod 0600 /etc/factoryctl/credentials/m39/claude-token /etc/factoryctl/credentials/m39/ssh/*'

# The root-owned stub claude in /usr/bin (the Dockerfile's other stub, in
# ~builder/.local/bin, is in the real home, which the session must not see).
docker exec -i "$NAME" sh -c 'cat > /usr/bin/claude && chown root:root /usr/bin/claude && chmod 0755 /usr/bin/claude' <<'EOF'
#!/bin/sh
echo "stub claude from /usr/bin, uid=$(id -u)"
EOF

# What root sees at /home/builder (ExecStartPre=+).
docker exec -i "$NAME" sh -c 'mkdir -p /usr/local/libexec && cat > /usr/local/libexec/probe-pre && chmod 0755 /usr/local/libexec/probe-pre' <<'EOF'
#!/bin/sh
echo "pre: uid=$(id -u)"
echo "pre: home fstype=$(stat -f -c %T /home/builder)"
echo "pre: home owner/mode=$(stat -c '%U:%G %a' /home/builder)"
echo "pre: home entries=$(ls -A /home/builder | tr '\n' ' ')"
echo "pre: /proc/1/root/home/builder entries=$(ls -A /proc/1/root/home/builder | tr '\n' ' ')"
echo "pre: home mounts=$(awk '$5 == "/home/builder" || index($5, "/home/builder/") == 1 { print $5 }' /proc/self/mountinfo | tr '\n' ' ')"
echo "pre: Projects dev:inode=$(stat -c '%d:%i' /home/builder/Projects)"
echo "pre: Projects/m39 dev:inode=$(stat -c '%d:%i' /home/builder/Projects/m39)"
if printf '%s\n' "$INVOCATION_ID" > /var/lib/factoryctl/probe-pre 2>/dev/null; then echo "pre: write /var/lib/factoryctl=ok"; else echo "pre: write /var/lib/factoryctl=refused"; fi
if printf '%s\n' "$INVOCATION_ID" > /etc/factoryctl/templates/probe-pre 2>/dev/null; then echo "pre: write /etc/factoryctl/templates=ok"; else echo "pre: write /etc/factoryctl/templates=refused"; fi
EOF

# The root step writes here (ProtectSystem= is not applied to `+`, row 6).
as_root 'mkdir -p /var/lib/factoryctl /etc/factoryctl/templates && chmod 0755 /var/lib/factoryctl /etc/factoryctl/templates'

# What the session sees (ExecStart=, as builder).
docker exec -i "$NAME" sh -c 'cat > /usr/local/libexec/probe-session && chmod 0755 /usr/local/libexec/probe-session' <<'EOF'
#!/bin/sh
echo "session: uid=$(id -u) user=$(id -un) HOME=$HOME"
echo "session: PATH=$PATH"
# Row 1: the home
echo "session: home fstype=$(stat -f -c %T /home/builder)"
echo "session: home owner/mode=$(stat -c '%U:%G %a' /home/builder)"
echo "session: home entries=$(ls -A /home/builder | tr '\n' ' ')"
echo "session: .cache entries=$(ls -A /home/builder/.cache 2>&1 | tr '\n' ' ')"
echo "session: home mounts:"
awk '$5 == "/home/builder" || index($5, "/home/builder/") == 1 { print "session: |", $5, $6, $9, $10, $11 }' /proc/self/mountinfo
# Row 2: ~/Projects
echo "session: Projects fstype=$(stat -f -c %T /home/builder/Projects) owner/mode=$(stat -c '%U:%G %a' /home/builder/Projects)"
echo "session: Projects entries=$(ls -A /home/builder/Projects | tr '\n' ' ')"
if printf '%s\n' "$INVOCATION_ID" > /home/builder/Projects/probe-written 2>/dev/null; then
    echo "session: Projects write=ok id=$INVOCATION_ID"
else
    echo "session: Projects write=refused"
fi
# Row 3: elsewhere in the home
for f in /home/builder/probe-elsewhere /home/builder/.local/probe-elsewhere; do
    if [ -e "$f" ]; then echo "session: before $f=present"; else echo "session: before $f=absent"; fi
done
if printf 'x\n' > /home/builder/probe-elsewhere 2>/dev/null && mkdir -p /home/builder/.local \
    && printf 'x\n' > /home/builder/.local/probe-elsewhere 2>/dev/null; then
    echo "session: elsewhere write=ok"
else
    echo "session: elsewhere write=refused"
fi
# Row 4: ~/.cache/ro
echo "session: ro read=$(cat /home/builder/.cache/ro/file 2>&1)"
# (the source is builder's own, so only the read-only bind can refuse these; the error is printed)
if err=$(touch /home/builder/.cache/ro/new 2>&1); then echo "session: ro write=ok"; else echo "session: ro write=refused: $err"; fi
if err=$( (printf 'y\n' >> /home/builder/.cache/ro/file) 2>&1); then echo "session: ro append=ok"; else echo "session: ro append=refused: $err"; fi
echo "session: ro mount options=$(awk '$5 == "/home/builder/.cache/ro" { print $6 }' /proc/self/mountinfo)"
# Row 5: credentials (names and hashes, never contents)
echo "session: CREDENTIALS_DIRECTORY=$CREDENTIALS_DIRECTORY"
(cd "$CREDENTIALS_DIRECTORY" && find . -mindepth 1 -printf 'session: cred %P %y %m %u\n' | sort)
(cd "$CREDENTIALS_DIRECTORY" && find . -type f -printf '%P\n' | sort | while read -r n; do
    echo "session: credhash $n $(sha256sum < "$n" | cut -d' ' -f1)"
done)
# Row 7: the credentials folder itself
echo "session: ls credentials=$(ls /etc/factoryctl/credentials 2>&1 | tr '\n' ' ')"
if cat /etc/factoryctl/credentials/m39/claude-token >/dev/null 2>&1; then
    echo "session: read credential file=ok"
else
    echo "session: read credential file=refused"
fi
# Row 8: claude
echo "session: command -v claude=$(command -v claude)"
echo "session: claude owner/mode=$(stat -c '%U:%G %a' "$(command -v claude)")"
echo "session: claude says=$(claude 2>&1)"
echo "session: end"
EOF

# The unit, as the brief gives it.
docker exec -i "$NAME" sh -c "cat > /etc/systemd/system/home-probe.socket" <<EOF
[Socket]
ListenStream=$SOCK
Accept=yes
SocketMode=0600
EOF
docker exec -i "$NAME" sh -c "cat > /etc/systemd/system/home-probe@.service" <<EOF
[Unit]
CollectMode=inactive-or-failed

[Service]
User=builder
StandardInput=socket
StandardOutput=socket
StandardError=socket
Environment=PATH=/usr/local/bin:/usr/bin
TemporaryFileSystem=/home/builder:mode=0700,uid=$BUID,gid=$BGID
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
EOF
as_root 'systemctl daemon-reload && systemctl start home-probe.socket'
say "   unit:"
in_c cat /etc/systemd/system/home-probe@.service | sed 's/^/   | /'

# connect <name>: one connection, the reply kept in $WORK/<name>.out, printed; then waits until no
# instance of the service is left.
connect() {
    local name=$1 gone=no
    docker exec "$NAME" sh -c "timeout 60 socat -t 30 - UNIX-CONNECT:$SOCK </dev/null" >"$WORK/$name.out" 2>&1 || true
    for _ in $(seq 1 30); do
        if [ -z "$(in_c systemctl list-units --all --no-legend --plain 'home-probe@*.service')" ]; then
            gone=yes
            break
        fi
        sleep 0.5
    done
    say "   ${name}: received:"
    sed 's/^/   | /' "$WORK/$name.out"
    [ "$gone" = yes ] || say "   ${name}: an instance of the service was still there 15 s after the connection ended"
}
val() { # val <name> <key>: the value after "<key>=" on the line starting with it
    # a missing line gives an empty value (the row then FAILs), never an abort under pipefail
    { grep -m1 -F -- "$2=" "$WORK/$1.out" || true; } | sed "s/^.*$(printf '%s' "$2" | sed 's/[][\/.*^$]/\\&/g')=//"
}
has() { grep -qF -- "$2" "$WORK/$1.out"; }

# ---------------------------------------------------------------------------------------------
say "== connections"
host_before=$(in_c ls -A /home/builder | tr '\n' ' ')
say "   the real /home/builder before: $host_before"
host_projects=$(in_c stat -c '%d:%i' /home/builder/Projects)
host_m39=$(in_c stat -c '%d:%i' /home/builder/Projects/m39)
connect first
host_pre_var=$(in_c sh -c 'cat /var/lib/factoryctl/probe-pre 2>/dev/null || echo missing')
host_pre_etc=$(in_c sh -c 'cat /etc/factoryctl/templates/probe-pre 2>/dev/null || echo missing')
host_written=$(in_c sh -c 'cat /home/builder/Projects/probe-written 2>/dev/null || echo missing')
host_elsewhere=$(in_c sh -c 'for f in /home/builder/probe-elsewhere /home/builder/.local/probe-elsewhere; do test -e "$f" && echo "$f"; done; true')
connect second
say "   the real /home/builder after: $(in_c ls -A /home/builder | tr '\n' ' ')"
say "   on the host: Projects/probe-written=$host_written; elsewhere files: ${host_elsewhere:-none}"
say "   on the host: Projects dev:inode=$host_projects, Projects/m39 dev:inode=$host_m39"
say "   on the host: /var/lib/factoryctl/probe-pre=$host_pre_var; /etc/factoryctl/templates/probe-pre=$host_pre_etc"
say "   journal (warnings and errors of the probe units):"
in_c journalctl --no-pager -q -p warning -u 'home-probe*' | sed 's/^/   | /' || true

# ---------------------------------------------------------------------------------------------
# Which of the unit's file-system settings apply to an `ExecStartPre=+` step: one oneshot unit per
# setting, its `+` step writing what it sees to /run/<unit>.out, read back from the host's view
# (none of the settings tested mounts anything at /run). The container is thrown away afterwards,
# so nothing is cleaned up.
say "== one setting per unit: what an ExecStartPre=+ step sees"
as_root 'set -e; mkdir -p /srv/tfs /opt/bind-src /opt/side-ro; touch /srv/tfs/real-marker /opt/bind-src/bind-marker /opt/side-ro/ro-marker /tmp/host-tmp-marker'
SIDE=
side() { # side <unit> <setting> <shell command run by the + step>
    local unit=$1 setting=$2 cmd=$3
    docker exec -i "$NAME" sh -c "cat > /usr/local/libexec/$unit-pre && chmod 0755 /usr/local/libexec/$unit-pre" <<EOF
#!/bin/sh
{ $cmd; } > /run/$unit.out 2>&1
EOF
    docker exec -i "$NAME" sh -c "cat > /etc/systemd/system/$unit.service" <<EOF
[Service]
Type=oneshot
User=builder
$setting
ExecStartPre=+/usr/local/libexec/$unit-pre
ExecStart=/bin/true
EOF
    as_root "systemctl daemon-reload && systemctl start $unit.service" || true
    SIDE=$(in_c cat "/run/$unit.out" 2>&1 | tr '\n' ' ')
    say "   $unit ($setting): $SIDE"
}
side side-tfs 'TemporaryFileSystem=/srv/tfs' 'echo "fstype=$(stat -f -c %T /srv/tfs) entries=[$(ls -A /srv/tfs | tr "\n" " ")]"'
side_tfs=$SIDE
side side-bind 'BindPaths=/opt/bind-src:/srv/bind' 'echo "entries=[$(ls -A /srv/bind 2>&1 | tr "\n" " ")]"'
side_bind=$SIDE
side side-robind 'BindReadOnlyPaths=/opt/side-ro:/srv/robind' 'echo "entries=[$(ls -A /srv/robind 2>&1 | tr "\n" " ")]"'
side_robind=$SIDE
side side-tmp 'PrivateTmp=yes' 'if test -e /tmp/host-tmp-marker; then echo "host tmp=seen"; else echo "host tmp=not seen"; fi'
side_tmp=$SIDE
side side-protsys 'ProtectSystem=strict' 'if touch /var/lib/side-marker; then echo "var/lib=writable"; else echo "var/lib=refused"; fi; if touch /etc/side-marker; then echo "etc=writable"; else echo "etc=refused"; fi'
side_protsys=$SIDE
side side-prothome 'ProtectHome=tmpfs' 'echo "home fstype=$(stat -f -c %T /home/builder) entries=[$(ls -A /home/builder | tr "\n" " ")]"'
side_prothome=$SIDE

# ---------------------------------------------------------------------------------------------
say "== rows"

check "0. the session ran, as builder" \
    sh -c "grep -q '^session: uid=$BUID user=builder HOME=/home/builder' '$WORK/first.out' && grep -q '^session: end' '$WORK/first.out' && grep -q '^session: end' '$WORK/second.out'"

entries=$(val first 'session: home entries')
check "1. the session's home is a tmpfs, builder:builder 0700, holding only the mount points (.cache Projects)" \
    [ "$(val first 'session: home fstype') $(val first 'session: home owner/mode') [$entries] [$(val first 'session: .cache entries')]" \
        = "tmpfs builder:builder 700 [.cache Projects ] [ro ]" ]

check "2. ~/Projects is the real folder, writable, and the file written there is on the host afterwards" \
    sh -c "grep -q '^session: Projects write=ok id=$host_written\$' '$WORK/first.out' && ! grep -q '^session: Projects fstype=tmpfs' '$WORK/first.out'"

check "3. a file written elsewhere in the home is gone on the host and in the next session" \
    sh -c "grep -q '^session: elsewhere write=ok' '$WORK/first.out' && [ -z '$host_elsewhere' ] \
        && grep -q '^session: before /home/builder/probe-elsewhere=absent' '$WORK/second.out' \
        && grep -q '^session: before /home/builder/.local/probe-elsewhere=absent' '$WORK/second.out'"

check "4. ~/.cache/ro is readable, and not writable because of the read-only bind (its source is writable by builder)" \
    sh -c "[ '$ro_control' = 'writable by builder' ] && grep -q '^session: ro read=read-only content\$' '$WORK/first.out' \
        && grep -q '^session: ro write=refused: .*Read-only file system' '$WORK/first.out' \
        && grep -q '^session: ro append=refused: .*Read-only file system' '$WORK/first.out' \
        && grep -q '^session: ro mount options=ro,' '$WORK/first.out'"

tok_hash=$(in_c sha256sum /etc/factoryctl/credentials/m39/claude-token | cut -d' ' -f1)
check "5. \$CREDENTIALS_DIRECTORY/probe-token holds the file (same sha256)" \
    has first "session: credhash probe-token $tok_hash"
cred_names=$(grep '^session: cred ' "$WORK/first.out" | awk '{ print $3 }' | tr '\n' ' ')
say "   5. credential names loaded: $cred_names"
folder=no
for f in example-one example-two; do
    h=$(in_c sha256sum "/etc/factoryctl/credentials/m39/ssh/$f" | cut -d' ' -f1)
    line=$(grep "^session: credhash .* $h\$" "$WORK/first.out" || true)
    say "   5. ssh/$f: ${line:-not loaded}"
    [ -n "$line" ] && folder=yes
done
say "   5. the folder line loaded ssh/*: $folder"

check "6. ExecStartPre=+ sees the session's mount view (the tmpfs home and the binds)" \
    sh -c "grep -q '^pre: uid=0' '$WORK/first.out' && grep -q '^pre: home fstype=tmpfs\$' '$WORK/first.out' \
        && grep -q '^pre: home entries=.cache Projects \$' '$WORK/first.out' \
        && grep -q '^pre: home mounts=/home/builder /home/builder/.cache/ro /home/builder/Projects \$' '$WORK/first.out'"
check "6. a bound folder in the root step's view is the host's own (same dev:inode: $host_projects, $host_m39)" \
    sh -c "grep -q '^pre: Projects dev:inode=$host_projects\$' '$WORK/first.out' && grep -q '^pre: Projects/m39 dev:inode=$host_m39\$' '$WORK/first.out'"
check "6. the root step writes /var/lib/factoryctl and /etc/factoryctl/templates, and the files are on the host" \
    sh -c "grep -q '^pre: write /var/lib/factoryctl=ok\$' '$WORK/first.out' && grep -q '^pre: write /etc/factoryctl/templates=ok\$' '$WORK/first.out' \
        && [ '$host_pre_var' = '$host_written' ] && [ '$host_pre_etc' = '$host_written' ]"

check "7. /etc/factoryctl/credentials is not readable by the session" \
    sh -c "grep -q '^session: ls credentials=.*Permission denied' '$WORK/first.out' && grep -q '^session: read credential file=refused' '$WORK/first.out'"

check "8. claude is the root-owned stub in /usr/bin, run with PATH=/usr/local/bin:/usr/bin" \
    sh -c "grep -q '^session: PATH=/usr/local/bin:/usr/bin\$' '$WORK/first.out' && grep -q '^session: command -v claude=/usr/bin/claude\$' '$WORK/first.out' \
        && grep -q '^session: claude owner/mode=root:root 755\$' '$WORK/first.out' && grep -q '^session: claude says=stub claude from /usr/bin, uid=$BUID\$' '$WORK/first.out'"

check "9. TemporaryFileSystem= is applied to a + step (it sees an empty tmpfs)" [ "$side_tfs" = "fstype=tmpfs entries=[] " ]
check "10. BindPaths= is applied to a + step (it sees the bound folder)" [ "$side_bind" = "entries=[bind-marker ] " ]
check "11. BindReadOnlyPaths= is applied to a + step (it sees the bound folder)" [ "$side_robind" = "entries=[ro-marker ] " ]
check "12. PrivateTmp= is not applied to a + step (it sees the host's /tmp)" [ "$side_tmp" = "host tmp=seen " ]
check "13. ProtectSystem=strict is not applied to a + step (/var/lib and /etc writable)" [ "$side_protsys" = "var/lib=writable etc=writable " ]
check "14. ProtectHome=tmpfs is not applied to a + step (it sees the real home)" \
    sh -c "case '$side_prothome' in *.gitconfig*) exit 0 ;; *) exit 1 ;; esac"

say "== $PASSES passed, $FAILS failed"
[ "$FAILS" = 0 ]
