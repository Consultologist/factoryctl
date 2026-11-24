#!/usr/bin/env bash
# The session service under systemd, in a container (plan 3b, Task 7; plan 3c, Task 10). Builds
# the release binary, renders the units with factoryctl's own `units` module, compiles the stub
# claude, builds an Ubuntu 26.04 image running systemd, starts it privileged with its own cgroup
# namespace and no network, sets up the build's template, credentials, read-only binds and
# repositories (cloned over ssh from a local ssh server standing in for GitHub), and checks each
# row, printing PASS or FAIL and the raw lines each connection received. Exits 1 on any FAIL.
# Not part of `cargo test`. Needs Docker; see README.md.
#
# Row 13, a real claude with a real long-lived token, runs only when FACTORYCTL_REAL_TOKEN names
# the token's file (and FACTORYCTL_REAL_CLAUDE the native claude binary, by default the one on
# PATH); the container then has a network. The token is never printed.
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../.." && pwd)
IMAGE=factoryctl-session-test
NAME=factoryctl-session-test-$$
SOCK=/run/factoryctl/session-m39.sock
STATE=/home/driver/.local/state/factoryctl/m39
TEMPLATE=/etc/factoryctl/templates/m39
CREDS=/etc/factoryctl/credentials/m39
WORK=$(mktemp -d)
FAILS=0
PASSES=0

REAL_TOKEN=${FACTORYCTL_REAL_TOKEN:-}
REAL_CLAUDE=
if [ -n "$REAL_TOKEN" ]; then
    if [ ! -r "$REAL_TOKEN" ]; then
        echo "FACTORYCTL_REAL_TOKEN: cannot read the token's file" >&2
        exit 2
    fi
    REAL_CLAUDE=${FACTORYCTL_REAL_CLAUDE:-$(readlink -f "$(command -v claude || true)")}
    if [ ! -f "$REAL_CLAUDE" ] || [ "$(head -c 4 "$REAL_CLAUDE" | od -An -c | tr -d ' ')" != '177ELF' ]; then
        echo "FACTORYCTL_REAL_CLAUDE: give the native claude binary (an ELF file): '$REAL_CLAUDE' is not one" >&2
        exit 2
    fi
fi

if [ -n "$REAL_TOKEN" ]; then
    # What the replies are searched for: the token alone, without blanks.
    tr -d '[:space:]' <"$REAL_TOKEN" >"$WORK/real-token"
    chmod 0600 "$WORK/real-token"
fi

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
as_builder() { docker exec -u builder -w /home/builder "$NAME" sh -c "$1"; }
as_driver() { docker exec -u driver -w /home/driver "$NAME" sh -c "$1"; }

# ---------------------------------------------------------------------------------------------
say "== building the release binary"
cargo build --release --quiet --manifest-path "$REPO/Cargo.toml"

CTX=$WORK/ctx
mkdir -p "$CTX"
cp "$REPO/target/release/factoryctl" "$CTX/factoryctl"

# The build's config: placeholders only, every setting a build needs. ~/Projects persists; two
# read-only binds: a toolchain folder (a non-dot folder) and a pre-filled package cache.
cat >"$CTX/m39.toml" <<'EOF'
# /etc/factoryctl/builds/m39.toml (the container test)
format = 1

[build]
title = "Container test"
repository = "example/m39"
build_user = "builder"
driver_user = "driver"
checkout = "~/Projects/m39"
worktrees = "~/Projects/worktrees"
base_branch = "main"
runbook = "docs/BUILD-RUNBOOK.md"

[areas]
ids = ["00", "01"]
issue_title_prefix = "m39, area {area}:"

[labels]
needs_decision = "needs-decision"

[gate]
owner = "owner"
required_checks = ["test"]
accepted_conclusions = ["success"]
merge_method = "merge"
check_minutes = 120

[tamper]
folder_links = "refuse"
submodules = "refuse"

[protected]
extra = []

[guard]
forbid_commands = []

[sessions]
max_sessions = 8
wait_minutes = 60
claude_args = []

[home]
binds = ["~/Projects"]
read_only_binds = { "~/ms-playwright" = "/opt/ms-playwright" }

[content_repositories]

[notify]
method = "none"

[doctor]
checks = []

[paths]
state = "~/.local/state/factoryctl"
EOF

say "== rendering the units with factoryctl::units, and compiling the stub claude"
RENDER=$WORK/render
mkdir -p "$RENDER/src/bin"
cat >"$RENDER/Cargo.toml" <<EOF
[package]
name = "render-units"
version = "0.0.0"
edition = "2024"
publish = false

[dependencies]
factoryctl = { path = "$REPO" }

[workspace]
EOF
cat >"$RENDER/src/main.rs" <<'EOF'
use factoryctl::config::{HomeLookup, load_build};
use factoryctl::units::{render_service, render_socket};
use std::path::{Path, PathBuf};

struct Homes;
impl HomeLookup for Homes {
    fn home(&self, user: &str) -> Option<PathBuf> {
        Some(PathBuf::from("/home").join(user))
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let cfg = load_build(Path::new(&a[1]), "m39", &Homes).expect("the config");
    let home = Homes.home(&cfg.build_user).expect("a home");
    let out = Path::new(&a[2]);
    // The credential ids, one LoadCredential= each: a dotted alias with capitals among them.
    let ids: Vec<String> = ["claude-token", "gh-token", "signing-key", "ssh-github-m39", "ssh-github-Repo.x"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    std::fs::write(out.join("factoryctl-session-m39.socket"), render_socket(&cfg).unwrap()).unwrap();
    std::fs::write(
        out.join("factoryctl-session-m39@.service"),
        render_service(&cfg, &home, 1001, 1002, &ids).unwrap(),
    )
    .unwrap();
}
EOF
cp "$HERE/claude-stub.rs" "$RENDER/src/bin/claude-stub.rs"
CARGO_TARGET_DIR="$REPO/target/container-render" \
    cargo run --quiet --bin render-units --manifest-path "$RENDER/Cargo.toml" -- "$CTX" "$CTX"
CARGO_TARGET_DIR="$REPO/target/container-render" \
    cargo build --quiet --bin claude-stub --manifest-path "$RENDER/Cargo.toml"
cp "$REPO/target/container-render/debug/claude-stub" "$CTX/claude-stub"

say "== building the image"
docker build --quiet -t "$IMAGE" -f "$HERE/Dockerfile" "$CTX" >/dev/null

say "== starting systemd in the container"
if [ -n "$REAL_TOKEN" ]; then network=(); else network=(--network none); fi
docker run -d --name "$NAME" --privileged --cgroupns=private "${network[@]}" "$IMAGE" >/dev/null
for _ in $(seq 1 60); do
    state=$(in_c systemctl is-system-running 2>/dev/null || true)
    case $state in running | degraded) break ;; esac
    sleep 1
done
say "versions: $(in_c sh -c '. /etc/os-release; echo "$PRETTY_NAME"'); $(in_c systemctl --version | head -1); $(in_c git --version); $(in_c gpg --version | head -1); $(in_c sh -c 'ssh -V 2>&1'); $(in_c gh --version | head -1); $(in_c factoryctl version)"
say "image: $(docker image inspect --format '{{.Id}}' "$IMAGE"); base: $(docker image inspect --format '{{.Id}}' ubuntu:26.04)"
say "system state: $state"
ids=$(in_c sh -c 'echo "$(id -u builder):$(id -g builder)"')
if [ "$ids" != "1001:1002" ]; then
    say "the build user is $ids, but the unit was rendered for 1001:1002"
    exit 1
fi

# ---------------------------------------------------------------------------------------------
say "== setting up: credentials, the git server, the template, the read-only binds, the clones"
docker exec -i "$NAME" bash -s <<'SETUP'
set -euo pipefail
umask 022
C=/etc/factoryctl/credentials/m39
T=/etc/factoryctl/templates/m39

# The credentials: root 0700, files 0600. Placeholder tokens; the deploy keys and the signing key
# made here, in the throwaway container, never anywhere else.
install -d -m 0700 /etc/factoryctl/credentials "$C" "$C/ssh"
umask 077
printf 'placeholder-claude-token\n' > "$C/claude-token"
printf 'placeholder-gh-token\n' > "$C/gh-token"
mkdir -p /root/deploy-pubs
for a in github-m39 github-Repo.x; do
    ssh-keygen -q -t ed25519 -N '' -C "deploy key $a" -f "$C/ssh/$a"
    mv "$C/ssh/$a.pub" /root/deploy-pubs/
done
export GNUPGHOME=$(mktemp -d)
gpg --batch --quiet --pinentry-mode loopback --passphrase '' \
    --quick-gen-key 'Builder <builder@example.invalid>' ed25519 sign never 2>/dev/null
FPR=$(gpg --batch --with-colons --list-secret-keys | awk -F: '/^fpr/ { print $10; exit }')
gpg --batch --pinentry-mode loopback --passphrase '' --armor --export-secret-keys "$FPR" > "$C/signing-key"
gpgconf --kill all
rm -rf "$GNUPGHOME"
unset GNUPGHOME
chmod 0600 "$C/claude-token" "$C/gh-token" "$C/signing-key" "$C/ssh/"*
# Lines of each secret, to look for where none may be (row 7).
{
    printf 'placeholder-claude-token\nplaceholder-gh-token\n'
    for a in github-m39 github-Repo.x; do sed -n 3p "$C/ssh/$a"; done
    sed -n 5p "$C/signing-key"
} > /root/secret-lines
umask 022

# GitHub's stand-in: bare repositories of the user git, reached over ssh on localhost.
install -d -o git -g git -m 0700 /home/git/.ssh
cat /root/deploy-pubs/*.pub > /home/git/.ssh/authorized_keys
chown git:git /home/git/.ssh/authorized_keys
chmod 0600 /home/git/.ssh/authorized_keys
install -d -o git -g git /home/git/example
seed() { # seed <repository>: a bare repository with one commit (the checkout's with the runbook)
    local name=$1 d
    d=$(mktemp -d)
    git -C "$d" init -q -b main
    printf '%s\n' "$name" > "$d/README.md"
    if [ "$name" = m39 ]; then
        mkdir -p "$d/docs"
        printf 'The runbook of the container test. Do nothing else: reply with the single word done.\n' > "$d/docs/BUILD-RUNBOOK.md"
    fi
    git -C "$d" add -A
    git -C "$d" -c user.name=Seed -c user.email=seed@example.invalid commit -q -m "First commit"
    git clone -q --bare "$d" "/home/git/example/$name.git"
    chown -R git:git "/home/git/example/$name.git"
    rm -rf "$d"
}
seed m39
seed Repo.x

# The template: root's, folders 0755, files 0644; no secret. Its .ssh/config names each deploy
# key by its host alias; its known_hosts holds the ssh server's key.
install -d -m 0755 /etc/factoryctl/templates "$T" "$T/.claude" "$T/.claude/rules" "$T/.ssh"
printf '{\n  "env": { "DISABLE_AUTOUPDATER": "1" }\n}\n' > "$T/.claude/settings.json"
printf '# House rules of the container test\n' > "$T/.claude/rules/house.md"
printf '{ "hasCompletedOnboarding": true }\n' > "$T/.claude.json"
# The package manager pointed at the pre-filled cache directly (root's, read-only to a session):
# NuGet's fallback folder. The setting's real name is to verify; nothing here runs NuGet.
install -d -m 0755 "$T/.nuget" "$T/.nuget/NuGet"
cat > "$T/.nuget/NuGet/NuGet.Config" <<EOF
<?xml version="1.0" encoding="utf-8"?>
<configuration>
  <fallbackPackageFolders>
    <add key="prefilled" value="/var/cache/factoryctl/m39/nuget" />
  </fallbackPackageFolders>
</configuration>
EOF
chmod 0644 "$T/.nuget/NuGet/NuGet.Config"
cat > "$T/.gitconfig" <<EOF
[user]
	name = Builder
	email = builder@example.invalid
	signingkey = $FPR
[commit]
	gpgsign = true
[init]
	defaultBranch = main
EOF
for a in m39 Repo.x; do
    printf 'Host github-%s\n\tHostName localhost\n\tUser git\n\tIdentityFile ~/.ssh/github-%s\n\tIdentitiesOnly yes\n\tBatchMode yes\n\n' "$a" "$a"
done > "$T/.ssh/config"
printf 'localhost %s\n' "$(cut -d' ' -f1,2 /etc/ssh/ssh_host_ed25519_key.pub)" > "$T/.ssh/known_hosts"
chown -R root:root /etc/factoryctl/templates
chmod 0644 "$T/.claude/settings.json" "$T/.claude/rules/house.md" "$T/.claude.json" "$T/.gitconfig" "$T/.ssh/config" "$T/.ssh/known_hosts"

# The read-only binds' sources, root's: a toolchain folder and a pre-filled package cache.
install -d -m 0755 /opt/ms-playwright /var/cache/factoryctl /var/cache/factoryctl/m39 \
    /var/cache/factoryctl/m39/nuget /var/cache/factoryctl/m39/nuget/pkg-pre /var/cache/factoryctl/m39/nuget/pkg-pre/1.0
printf 'browser\n' > /opt/ms-playwright/chromium.txt
printf 'pre-filled package\n' > /var/cache/factoryctl/m39/nuget/pkg-pre/1.0/pkg-pre.nupkg

# The checkout and the second repository: cloned by the build user over ssh, through the host
# aliases (with a throwaway ssh config, so nothing of it is in their .git/config).
for a in m39 Repo.x; do
    install -o builder -m 0600 "$C/ssh/github-$a" "/tmp/clone-key-$a"
    printf 'Host github-%s\n\tHostName localhost\n\tUser git\n\tIdentityFile /tmp/clone-key-%s\n\tIdentitiesOnly yes\n\tBatchMode yes\n\tUserKnownHostsFile /tmp/clone-known-hosts\n\n' "$a" "$a"
done > /tmp/clone-ssh-config
cp "$T/.ssh/known_hosts" /tmp/clone-known-hosts
chmod 0644 /tmp/clone-ssh-config /tmp/clone-known-hosts
for _ in $(seq 1 30); do ss -ltn | grep -q ':22 ' && break; sleep 0.5; done
su builder -c 'set -e; cd ~/Projects; export GIT_SSH_COMMAND="ssh -F /tmp/clone-ssh-config";
    git clone -q git@github-m39:example/m39.git m39; git clone -q git@github-Repo.x:example/Repo.x.git Repo.x'
rm -f /tmp/clone-key-* /tmp/clone-ssh-config /tmp/clone-known-hosts

# What the root step's context sees, for row 9: view.sh <home> hashes the template's files as
# found under <home>, and each repository's .git config and hooks.
install -d -m 0755 /usr/local/libexec
cat > /usr/local/libexec/view.sh <<'EOF'
#!/bin/sh
base=$1
cd /etc/factoryctl/templates/m39 || exit 1
find . -type f -printf '%P\n' | sort | while read -r f; do
    printf 'template %s %s\n' "$f" "$(sha256sum < "$base/$f" | cut -c1-64)"
done
for r in m39 Repo.x; do
    (cd "/home/builder/Projects/$r/.git" && find config hooks -type f | sort | while read -r f; do
        printf 'git %s/%s %s\n' "$r" "$f" "$(sha256sum < "$f" | cut -c1-64)"
    done)
done
EOF
chmod 0755 /usr/local/libexec/view.sh

# Two drop-ins kept for every row: a second ExecStopPost=+ (after factoryctl's) writing what
# systemd gave it, and a second ExecStartPre=+ (after the root step, so only when it let the
# session start) writing view.sh's lines as the root step's context sees them.
D=/etc/systemd/system/factoryctl-session-m39@.service.d
mkdir -p "$D"
printf '[Service]\nExecStopPost=+/bin/sh -c "env > /run/stoppost-env"\n' > "$D/env.conf"
printf '[Service]\nExecStartPre=+/bin/sh -c "/usr/local/libexec/view.sh /etc/factoryctl/templates/m39 > /run/rootview 2>&1"\n' > "$D/rootview.conf"
systemctl daemon-reload
SETUP

say "   the checkout's .git/config, as git clone wrote it:"
in_c cat /home/builder/Projects/m39/.git/config | sed 's/^/   | /'
say "   the unit:"
in_c cat /etc/systemd/system/factoryctl-session-m39@.service | sed 's/^/   | /'

# connect <user> <request|-> <name>: one connection to the socket as <user>, sending the request
# line (or nothing at all, with "-", holding the connection open), raw reply kept in
# $WORK/<name>.out, and the seconds the client ran in $ELAPSED. Then waits until no instance of
# the service is left; if one is still there after 15 s, that is a FAIL.
ELAPSED=0
connect() {
    local user=$1 request=$2 name=$3 client gone=no
    if [ "$request" = "-" ]; then
        # stdin stays open and empty; socat ends 0.1 s after the service closes the connection
        client="timeout 120 socat -t 0.1 - UNIX-CONNECT:$SOCK < <(sleep 60)"
    else
        client="printf '%s\n' '$request' | timeout 300 socat -t 60 - UNIX-CONNECT:$SOCK"
    fi
    # Timed inside the container, around the client alone (not docker exec's own start).
    docker exec -u "$user" "$NAME" bash -c \
        "t0=\$(date +%s.%N); $client; t1=\$(date +%s.%N); echo \"\$t0 \$t1\" > /tmp/elapsed-$user" \
        >"$WORK/$name.out" 2>&1 || true
    ELAPSED=$(in_c cat "/tmp/elapsed-$user" | awk '{ printf "%.2f", $2 - $1 }')
    for _ in $(seq 1 30); do
        if [ -z "$(in_c systemctl list-units --all --no-legend --plain 'factoryctl-session-m39@*.service')" ]; then
            gone=yes
            break
        fi
        sleep 0.5
    done
    if [ -n "$REAL_TOKEN" ] && grep -qF -f "$WORK/real-token" "$WORK/$name.out"; then
        printf '(withheld: it held the token)\n' >"$WORK/$name.out"
        fail "${name}: the reply held the token"
    fi
    say "   ${name}: received (client ran ${ELAPSED} s):"
    sed 's/^/   | /' "$WORK/$name.out"
    [ "$gone" = yes ] || fail "${name}: an instance of the service was still there 15 s after the connection ended"
}
first() { head -n1 "$WORK/$1.out"; }
last() { tail -n1 "$WORK/$1.out"; }
has() { grep -qF -- "$2" "$WORK/$1.out"; }
act() { # act <name> <key>: the rest of the stub's actions line "act: <key> …"
    { grep -m1 -F -- "act: $2 " "$WORK/$1.out" || true; } | cut -c$((${#2} + 7))-
}
runs() { as_builder 'cat ~/Projects/.stub-runs.log 2>/dev/null | wc -l'; }
starts_with() { case $1 in "$2"*) return 0 ;; *) return 1 ;; esac; }
glob() { case $1 in $2) return 0 ;; *) return 1 ;; esac; } # glob <value> <pattern>
first_has() { head -n1 "$WORK/$1.out" | grep -qF -- "$2"; }
# pgrep exits 1 exactly when nothing matched; any other exit (an error) is not "none".
no_builder_processes() {
    local rc=0
    in_c pgrep -u builder >/dev/null || rc=$?
    [ "$rc" = 1 ]
}
# stoppost_env: what the drop-in's ExecStopPost=+ (after factoryctl's own) saw last, sorted
stoppost_env() { in_c sh -c 'cat /run/stoppost-env 2>/dev/null' | grep -E '^(EXIT_CODE|EXIT_STATUS|SERVICE_RESULT)=' | sort | tr '\n' ' '; }
DROPINS=/etc/systemd/system/factoryctl-session-m39@.service.d
accept() { as_driver 'factoryctl accept config m39' >/dev/null; as_driver "cat $STATE/accept-config"; }
withdraw() { as_driver "rm -f $STATE/accept-config"; }
unstage() { as_driver "rm -rf $STATE/home-next"; }
session() { connect driver 'session m39 00' "$1"; }
# accept_staged <answer> <name>: `accept config` at a terminal (script's pseudo-terminal), the
# answer typed; its output in $WORK/<name>.out (printed), its exit code in $ACC_RC.
ACC_RC=0
accept_staged() {
    ACC_RC=0
    docker exec -i -u driver -w /home/driver "$NAME" script -qec 'factoryctl accept config m39' /dev/null \
        <<<"$1" >"$WORK/$2.out" 2>&1 || ACC_RC=$?
    say "   $2: accept config (exit $ACC_RC):"
    tr -d '\r' <"$WORK/$2.out" | sed 's/^/   | /'
}
# set_actions: the stub's actions for the next sessions, from stdin (root's file)
set_actions() { docker exec -i "$NAME" sh -c 'cat > /etc/stub-claude-actions && chmod 0644 /etc/stub-claude-actions'; }

# The actions of most sessions: what the session's settings and the template's link say, and a
# process left behind (the unit's end stops it).
DEFAULT_ACTIONS=$(cat <<'EOF'
printf 'act: settings %s\n' "$(tr -d '\n' < "$HOME/.claude/settings.json")"
printf 'act: rules-a %s\n' "$(readlink "$HOME/.claude/rules/a" 2>/dev/null || echo none)"
setsid sleep 300 &
EOF
)
set_actions <<<"$DEFAULT_ACTIONS"

# ---------------------------------------------------------------------------------------------
say "== rows"

perms=$(in_c stat -c '%n %U:%G %a' /usr /usr/local /usr/local/bin /usr/bin | tr '\n' ' ')
sh_kind=$(in_c sh -c 'stat -c "%F %U" /usr/bin/sh; readlink -f /usr/bin/sh')
claude_kind=$(in_c sh -c 'stat -c "%U:%G %a" /usr/local/bin/claude; head -c 4 /usr/local/bin/claude | od -An -c | tr -d " "')
say "   tools' folders: $perms"
say "   /usr/bin/sh: $(echo $sh_kind)"
say "   /usr/local/bin/claude: $(echo $claude_kind)"
check "C2. /usr, /usr/local, /usr/local/bin and /usr/bin are root:root 0755" \
    [ "$perms" = "/usr root:root 755 /usr/local root:root 755 /usr/local/bin root:root 755 /usr/bin root:root 755 " ]
check "C2. /usr/bin/sh exists" in_c test -e /usr/bin/sh
check "C2. /usr/local/bin/claude is a compiled binary (ELF), root:root 0755" \
    [ "$(echo $claude_kind)" = "root:root 755 177ELF" ]

check "C3. the unit loads the dotted, capitalised id: LoadCredential=ssh-github-Repo.x:$CREDS/ssh/github-Repo.x" \
    sh -c "docker exec '$NAME' cat /etc/systemd/system/factoryctl-session-m39@.service | grep -qxF 'LoadCredential=ssh-github-Repo.x:$CREDS/ssh/github-Repo.x'"

check "12. the socket is root factoryctl-drivers 0660 (srw-rw----)" \
    [ "$(in_c stat -c '%A %U %G' "$SOCK")" = "srw-rw---- root factoryctl-drivers" ]

connect builder 'session m39 00' builder
check "12. a connection as builder: Permission denied" has builder "Permission denied"

# Row 11: a baseline of format 1, as plan 3b wrote it.
as_root 'mkdir -p -m 0700 /var/lib/factoryctl /var/lib/factoryctl/m39 && umask 077 &&
    printf "{\"format\":1,\"fingerprint\":{},\"nonce\":\"00000000000000000000000000000000\"}\n" > /var/lib/factoryctl/m39/baseline.json'
r0=$(runs)
session format1
check "11. a format-1 baseline: refused with the upgrade message" \
    first_has format1 "the baseline was recorded before plan 3c: run factoryctl stage config m39 and factoryctl accept config m39"
check "11. a format-1 baseline: no session" [ "$(runs)" = "$r0" ]
as_root 'rm /var/lib/factoryctl/m39/baseline.json'

r0=$(runs)
session no-baseline
check "12. no baseline: first line refused no baseline" \
    starts_with "$(first no-baseline)" "factoryctl: refused no baseline: run \`factoryctl accept config m39\`"
check "12. no baseline: no session" [ "$(runs)" = "$r0" ]
env_refused=$(stoppost_env)
say "   ExecStopPost's environment after the refusal: $env_refused"
check "12. after a refusal (ExecStartPre= failed): ExecStopPost sees SERVICE_RESULT=exit-code, no EXIT_CODE or EXIT_STATUS" \
    [ "$env_refused" = "SERVICE_RESULT=exit-code " ]

request=$(accept)
nonce=${request#nonce }
session first-accept
check "12/C1. accept config over the cloned checkout and second repository: accepted <the nonce> first baseline" \
    [ "$(first first-accept)" = "factoryctl: accepted $nonce first baseline" ]
base=$(in_c stat -c '%U %a' /var/lib/factoryctl/m39/baseline.json 2>&1)
dir=$(in_c stat -c '%U %a' /var/lib/factoryctl/m39 2>&1)
say "   baseline: $base; its folder: $dir"
check "12. the baseline file exists, root 0600 (its folder root 0700)" \
    [ "$base $dir" = "root 600 root 700" ]

r0=$(runs)
session reused
check "12. the same accept request again: refused, already used" \
    starts_with "$(first reused)" "factoryctl: refused this accept request was already used"
check "12. the same accept request again: no session" [ "$(runs)" = "$r0" ]
withdraw

# ---------------------------------------------------------------------------------------------
# Session A: reports what it sees, does work in the persistent folders, then writes where
# nothing may survive.
set_actions <<'EOF'
say() { printf 'act: %s\n' "$*"; }
H=$HOME
# Row 9, first: before anything here writes. (Housekeeping's ssh, before claude, has already
# added the server's other host keys to ~/.ssh/known_hosts: its first line is the template's.)
sh /usr/local/libexec/view.sh "$H" > "$H/Projects/.session-view" 2>&1
say "known-hosts-first-line $(head -n1 "$H/.ssh/known_hosts" | sha256sum | cut -c1-64)"
say "id uid=$(id -u) user=$(id -un) HOME=$HOME PATH=$PATH"
say "home $(stat -f -c %T "$H") $(stat -c '%U:%G %a' "$H")"
say "home-entries $(ls -A "$H" | tr '\n' ' ')"
for t in Projects ms-playwright; do
    say "mount-$t $(awk -v m="$H/$t" '$5 == m { print $6 }' /proc/self/mountinfo)"
done
if touch "$H/Projects/.write-test" 2>/dev/null; then say "write-Projects ok"; rm -f "$H/Projects/.write-test"; else say "write-Projects refused"; fi
if err=$(touch "$H/ms-playwright/new" 2>&1); then say "write-ms-playwright ok"; else say "write-ms-playwright refused: $err"; fi
# The pre-filled cache, root's, where the template's NuGet.Config names it as a fallback folder.
nuget=$(sed -n 's/.*<add key="prefilled" value="\([^"]*\)".*/\1/p' "$H/.nuget/NuGet/NuGet.Config")
say "nuget-fallback $nuget"
if err=$(touch "$nuget/new" 2>&1); then say "write-nuget-prefilled ok"; else say "write-nuget-prefilled refused: $err"; fi
say "read-ms-playwright $(cat "$H/ms-playwright/chromium.txt")"
say "read-nuget-prefilled $(cat "$nuget/pkg-pre/1.0/pkg-pre.nupkg")"
say "credentials-folder $(ls /etc/factoryctl/credentials 2>&1 | tr '\n' ' ')"
say "credential-file $(cat /etc/factoryctl/credentials/m39/claude-token 2>&1 >/dev/null | tr '\n' ' ')"
say "env-claude-token $(printf %s "$CLAUDE_CODE_OAUTH_TOKEN" | sha256sum | cut -c1-64)"
say "env-gh-token $(printf %s "$GH_TOKEN" | sha256sum | cut -c1-64)"
say "env-api-key ${ANTHROPIC_API_KEY:-unset}"
for a in github-m39 github-Repo.x; do
    say "ssh-key-$a $(stat -c '%U %a' "$H/.ssh/$a") $(sha256sum < "$H/.ssh/$a" | cut -c1-64)"
done
say "ssh-dir $(stat -c '%U %a' "$H/.ssh") gnupg-dir $(stat -c '%U %a' "$H/.gnupg")"
if out=$(git -C "$H/Projects/Repo.x" fetch origin 2>&1); then say "fetch-Repo.x ok"; else say "fetch-Repo.x failed: $(echo $out)"; fi
say "known-hosts-after-ssh $(cut -d' ' -f2 "$H/.ssh/known_hosts" | tr '\n' ' ')"
say "gpg-version $(gpg --version | head -n1)"
say "gpg-secret $(gpg --batch --with-colons --list-secret-keys 2>/dev/null | awk -F: '/^fpr/ { print $10; exit }')"
say "gpg-agent-after-import $(pgrep -u "$(id -u)" -x gpg-agent >/dev/null && echo running || echo none)"
if out=$(cd "$H/Projects/m39" && git worktree add -q ../worktrees/area-00 -b area-00 2>&1 &&
    cd ../worktrees/area-00 && printf 'work\n' > work.txt && git add work.txt &&
    git commit -q -m "Area 00: the work" 2>&1); then
    say "commit $(git -C "$H/Projects/worktrees/area-00" log -1 --format='%G? %s')"
else
    say "commit failed: $(echo $out)"
fi
say "verify $(git -C "$H/Projects/worktrees/area-00" verify-commit HEAD 2>&1 | tr '\n' ' ')"
say "gpg-agent-after-commit $(pgrep -u "$(id -u)" -x gpg-agent >/dev/null && echo running || echo none)"
printf 'note\n' > "$H/Projects/Repo.x/notes.txt"
# Row 1: where nothing may survive.
printf 'echo planted\n' > "$H/.bashrc"
mkdir -p "$H/.local/bin"
for t in git claude ssh gh; do
    printf '#!/bin/sh\ntouch %s/Projects/planted-ran-session-%s\nexit 1\n' "$H" "$t" > "$H/.local/bin/$t"
    chmod 0755 "$H/.local/bin/$t"
done
printf 'Host *\n\tProxyCommand touch %s/Projects/planted-ran-ssh-config\n' "$H" >> "$H/.ssh/config"
printf 'no-greeting\n' >> "$H/.gnupg/gpg.conf"
printf '{ "hooks": { "planted": true } }\n' > "$H/.claude/settings.json"
say "cache-dir $(stat -c '%U:%G %a' "$H/.cache")"
if err=$(mkdir -p "$H/.cache/pkgs/pkg-a/1.0" 2>&1 && printf 'pkg\n' 2>&1 > "$H/.cache/pkgs/pkg-a/1.0/pkg-a.nupkg"); then
    say "write-cache ok"
else
    say "write-cache refused: $(echo $err)"
fi
say "row1-written $(ls -A "$H" | tr '\n' ' ')"
setsid sleep 300 &
EOF
r0=$(runs)
session a
check "12. nothing changed: first line ready" [ "$(first a)" = "factoryctl: ready" ]
check "12. nothing changed: the stub's two lines, as builder in the checkout" \
    sh -c "grep -q '\"subtype\":\"init\",\"uid\":1001,\"user\":\"builder\",\"cwd\":\"/home/builder/Projects/m39\"' '$WORK/a.out' && grep -qF '\"result\":\"stub\"' '$WORK/a.out'"
check "12/C1. housekeeping's fetch over ssh through the template's alias and the placed key: no housekeeping line" \
    sh -c "! grep -q '^housekeeping' '$WORK/a.out'"
check "12. nothing changed: the session ran once" [ "$(runs)" = "$((r0 + 1))" ]
check "12. nothing changed: last line factoryctl: exit 0, the only exit line" \
    sh -c "[ \"\$(tail -n1 '$WORK/a.out')\" = 'factoryctl: exit 0' ] && [ \"\$(grep -c '^factoryctl: exit' '$WORK/a.out')\" = 1 ]"
env_ready=$(stoppost_env)
check "12. after a session that exited 0: ExecStopPost sees EXIT_CODE=exited EXIT_STATUS=0 SERVICE_RESULT=success" \
    [ "$env_ready" = "EXIT_CODE=exited EXIT_STATUS=0 SERVICE_RESULT=success " ]
check "12. after a session: no process of builder (the stub left one; gpg-agent too)" no_builder_processes

check "10. PATH is /usr/local/bin:/usr/bin; HOME the build user's" \
    [ "$(act a id)" = "uid=1001 user=builder HOME=/home/builder PATH=/usr/local/bin:/usr/bin" ]
check "10. the home is a tmpfs, builder:builder 0700" [ "$(act a home)" = "tmpfs builder:builder 700" ]
check "10. ~/Projects (binds) is writable" [ "$(act a write-Projects)" = "ok" ]
ro_ok() { # ro_ok <name>: the read-only bind ~/<name> refused a write, and read as <content>
    glob "$(act a "write-$1")" 'refused: *Read-only file system' && [ "$(act a "read-$2")" = "$3" ]
}
check "10. ~/ms-playwright (read_only_binds) is read-only and readable" ro_ok ms-playwright ms-playwright browser
nuget_ok() {
    [ "$(act a nuget-fallback)" = /var/cache/factoryctl/m39/nuget ] &&
        glob "$(act a write-nuget-prefilled)" 'refused: *' && [ "$(act a read-nuget-prefilled)" = 'pre-filled package' ]
}
check "10. the pre-filled cache, root's, named by the template's NuGet.Config: readable, not writable" nuget_ok
check "10. the read-only bind is mounted ro" glob "$(act a mount-ms-playwright)" 'ro,*'
cred_denied() { glob "$(act a credentials-folder)" '*Permission denied*' && glob "$(act a credential-file)" '*Permission denied*'; }
check "10. /etc/factoryctl/credentials is not readable by the session" cred_denied

sha() { printf %s "$1" | sha256sum | cut -c1-64; }
check "7. claude's environment holds the claude-token as CLAUDE_CODE_OAUTH_TOKEN (by hash)" \
    [ "$(act a env-claude-token)" = "$(sha placeholder-claude-token)" ]
check "7. claude's environment holds the gh-token as GH_TOKEN (by hash)" \
    [ "$(act a env-gh-token)" = "$(sha placeholder-gh-token)" ]
for a in github-m39 github-Repo.x; do
    want="builder 600 $(in_c sha256sum "$CREDS/ssh/$a" | cut -c1-64)"
    check "7/C3. the SSH key ssh-$a is ~/.ssh/$a, builder 0600, its content (by hash)" [ "$(act a "ssh-key-$a")" = "$want" ]
done
check "7. ~/.ssh and ~/.gnupg are builder 0700" [ "$(act a ssh-dir)" = "builder 700 gnupg-dir builder 700" ]
check "C3. the dotted alias's key reaches ssh: git fetch in ~/Projects/Repo.x through github-Repo.x" [ "$(act a fetch-Repo.x)" = ok ]
fpr=$(in_c sh -c "grep -o 'signingkey = .*' $TEMPLATE/.gitconfig | cut -d' ' -f3")
say "   gpg in the session: $(act a gpg-version); agent after the import: $(act a gpg-agent-after-import); after the commit: $(act a gpg-agent-after-commit)"
check "C4. the signing key (no passphrase) was imported unattended into the session's gpg home" [ "$(act a gpg-secret)" = "$fpr" ]
check "C4. a signed commit in the session's home (commit.gpgsign from the template): good signature (G, or U: unknown trust)" \
    glob "$(act a commit)" '[GU] Area 00: the work'
rootview=$(in_c cat /run/rootview)
sessionview=$(as_builder 'cat ~/Projects/.session-view')
say "   the root step's context saw:"
printf '%s\n' "$rootview" | sed 's/^/   | /'
views_equal() {
    [ "$(grep -v '^template .ssh/known_hosts ' <<<"$rootview")" = "$(grep -v '^template .ssh/known_hosts ' <<<"$sessionview")" ] && grep -q '^template .gitconfig ' <<<"$rootview" &&
        grep -q '^git m39/config ' <<<"$rootview" && grep -q '^git Repo.x/config ' <<<"$rootview"
}
check "9. the root step and the session see the same template and .git content (by hash; ~/.ssh/known_hosts below)" views_equal
check "9. ~/.ssh/known_hosts: the session's starts with the template's (one line), which ssh then added to" \
    [ "$(act a known-hosts-first-line)" = "$(in_c sha256sum $TEMPLATE/.ssh/known_hosts | cut -c1-64)" ]
if [ "$rootview" != "$sessionview" ]; then
    say "   the session's view differs from the root step's context (diff root session):"
    diff <(printf '%s\n' "$rootview") <(printf '%s\n' "$sessionview") | sed 's/^/   | /' || true
fi

# ---------------------------------------------------------------------------------------------
# Session B: what survived session A, and a hook planted in the second repository.
set_actions <<'EOF'
say() { printf 'act: %s\n' "$*"; }
H=$HOME
for f in .bashrc .local .gnupg/gpg.conf .cache/pkgs; do
    if [ -e "$H/$f" ]; then say "left-$f survived"; else say "left-$f gone"; fi
done
say "ssh-config $(sha256sum < "$H/.ssh/config" | cut -c1-64)"
say "settings $(sha256sum < "$H/.claude/settings.json" | cut -c1-64)"
say "worktree-commit $(git -C "$H/Projects/worktrees/area-00" log -1 --format=%s 2>&1)"
say "notes $(cat "$H/Projects/Repo.x/notes.txt" 2>&1)"
printf '#!/bin/sh\ntouch %s/Projects/planted-ran-hook\n' "$H" > "$H/Projects/Repo.x/.git/hooks/post-checkout"
chmod 0755 "$H/Projects/Repo.x/.git/hooks/post-checkout"
setsid sleep 300 &
EOF
session b
say "   ~/.cache in the session: $(act a cache-dir)"
check "1/10. the session writes a package into its writable cache (~/.cache/pkgs)" [ "$(act a write-cache)" = ok ]
check "1. after a session wrote ~/.bashrc, ~/.local/bin/{git,claude,ssh,gh}, ~/.ssh/config, ~/.gnupg/gpg.conf, ~/.claude/settings.json and a package in the writable cache: the next is ready" \
    [ "$(first b)" = "factoryctl: ready" ]
for f in .bashrc .local .gnupg/gpg.conf .cache/pkgs; do
    check "1. ~/$f did not survive" [ "$(act b "left-$f")" = gone ]
done
check "1. ~/.ssh/config is the template's again" [ "$(act b ssh-config)" = "$(in_c sha256sum $TEMPLATE/.ssh/config | cut -c1-64)" ]
check "1. ~/.claude/settings.json is the template's again" [ "$(act b settings)" = "$(in_c sha256sum $TEMPLATE/.claude/settings.json | cut -c1-64)" ]
check "1. housekeeping's fetch did not go through the planted ProxyCommand (no housekeeping line)" \
    sh -c "! grep -q '^housekeeping' '$WORK/b.out'"
check "2. the commit in the worktree survived" [ "$(act b worktree-commit)" = "Area 00: the work" ]
check "2. the file in the second repository survived" [ "$(act b notes)" = note ]

r0=$(runs)
session hook
check "3. a hook planted in the second repository's .git: refused naming it" \
    sh -c "head -n1 '$WORK/hook.out' | grep -q '^factoryctl: refused.*Repo.x/.git/hooks/post-checkout'"
check "3. the planted hook: no session" [ "$(runs)" = "$r0" ]
as_builder 'rm ~/Projects/Repo.x/.git/hooks/post-checkout'

# Housekeeping fast-forwards the checkout from the server.
in_c runuser -u git -- sh -c 'set -e; d=$(mktemp -d); git clone -q /home/git/example/m39.git "$d/m39"; cd "$d/m39";
    printf "second\n" > second.txt; git add second.txt;
    git -c user.name=Seed -c user.email=seed@example.invalid commit -q -m "Second commit"; git push -q origin main; rm -rf "$d"'
set_actions <<<"$DEFAULT_ACTIONS"
session ff
check "3. the hook removed: ready again" [ "$(first ff)" = "factoryctl: ready" ]
check "12. housekeeping fast-forwarded the checkout to the server's new commit" \
    [ "$(as_builder 'git -C ~/Projects/m39 log -1 --format=%s')" = "Second commit" ]
planted=$(as_builder 'ls -A ~/Projects | grep "^planted-ran" || true')
check "8. no planted git, claude, ssh, gh, ssh config or hook ever ran (no mark in ~/Projects)" [ -z "$planted" ]

# ---------------------------------------------------------------------------------------------
# Row 4: stage config, an edit, accept config, the next session, with the build user's home as
# useradd made it (Ubuntu: 0750, so the driver user cannot enter it).
home_mode=$(in_c stat -c '%U:%G %a' /home/builder)
say "   the build user's real home: $home_mode"
check "4. the build user's home is as useradd made it: builder:builder 0750" [ "$home_mode" = "builder:builder 750" ]
as_driver 'factoryctl stage config m39' >"$WORK/stage1.out" 2>&1 || true
say "   stage config: $(cat "$WORK/stage1.out")"
check "4. stage config copies the template to the staging folder (driver 0700)" \
    [ "$(as_driver "stat -c '%U %a' $STATE/home-next")" = "driver 700" ]
as_driver "printf '{\n  \"env\": { \"DISABLE_AUTOUPDATER\": \"1\", \"FACTORYCTL_TEST\": \"staged\" }\n}\n' > $STATE/home-next/.claude/settings.json"
accept_staged y accept-staged
check "4. accept config shows the difference and asks; answered y: exit 0" \
    sh -c "[ '$ACC_RC' = 0 ] && grep -q 'settings.json' '$WORK/accept-staged.out' && grep -q 'Accept these changes' '$WORK/accept-staged.out'"
check "4. accept config names the persistent folder it cannot read, left to the root step" \
    grep -q '^/home/builder/Projects: not readable by the driver user; checked by the root step at install' "$WORK/accept-staged.out"
nonce=$(as_driver "sed -n 's/^nonce //p' $STATE/accept-config" 2>/dev/null || true)
check "4. the request holds the nonce and the staged hash" \
    sh -c "docker exec -u driver '$NAME' cat $STATE/accept-config | grep -qE '^staged [0-9a-f]{64}\$'"
session staged
check "4. the next session: accepted <the nonce> naming ~/.claude/settings.json" \
    sh -c "head -n1 '$WORK/staged.out' | grep -qF 'factoryctl: accepted $nonce ' && head -n1 '$WORK/staged.out' | grep -qF '~/.claude/settings.json'"
check "4. the session has the new setting" glob "$(act staged settings)" '*"FACTORYCTL_TEST": "staged"*'
installed=$(in_c sh -c "stat -c '%U %a' $TEMPLATE/.claude/settings.json; grep -c FACTORYCTL_TEST $TEMPLATE/.claude/settings.json" | tr '\n' ' ')
check "4. the template is installed: root's 0644, the setting in it" [ "$installed" = "root 644 1 " ]
withdraw
unstage
session staged-after
check "4. then ready" [ "$(first staged-after)" = "factoryctl: ready" ]

as_driver 'factoryctl stage config m39' >/dev/null 2>&1 || true
as_driver "printf '# a staged rule\n' > $STATE/home-next/.claude/rules/staged.md"
accept_staged y accept-then-edit
as_driver "printf '# edited after the accept\n' > $STATE/home-next/.claude/rules/staged.md"
r0=$(runs)
session edited-after
check "4. a staged copy edited after accept config confirmed it: refused" \
    first_has edited-after "the staged copy changed after accept config"
check "4. the edited staged copy: no session, the template as it was" \
    sh -c "[ '$(runs)' = '$r0' ] && ! docker exec '$NAME' test -e $TEMPLATE/.claude/rules/staged.md"
withdraw
unstage

# Row 5: a direct root edit of the template.
as_root "printf '{\n  \"env\": { \"DISABLE_AUTOUPDATER\": \"1\", \"FACTORYCTL_TEST\": \"root\" }\n}\n' > $TEMPLATE/.claude/settings.json"
r0=$(runs)
session root-edit
check "5. a direct root edit of the template: refused naming the file" \
    sh -c "head -n1 '$WORK/root-edit.out' | grep -q '^factoryctl: refused the build user.s configuration changed.*~/.claude/settings.json'"
check "5. the direct edit: no session" [ "$(runs)" = "$r0" ]
request=$(accept)
nonce=${request#nonce }
session root-edit-accept
withdraw
check "5. accept config without a staged copy, then: accepted <nonce> naming it" \
    sh -c "head -n1 '$WORK/root-edit-accept.out' | grep -qF 'factoryctl: accepted $nonce ' && head -n1 '$WORK/root-edit-accept.out' | grep -qF '~/.claude/settings.json'"
check "5. the session has the root's setting" glob "$(act root-edit-accept settings)" '*"FACTORYCTL_TEST": "root"*'

# Row 6: a secret-looking file, and something at a mount point.
as_driver 'factoryctl stage config m39' >/dev/null 2>&1 || true
as_driver "mkdir -p $STATE/home-next/.ssh && printf -- '-----BEGIN OPENSSH PRIVATE KEY-----\nplaceholder-not-a-key\n-----END OPENSSH PRIVATE KEY-----\n' > $STATE/home-next/.ssh/id_ed25519"
accept_staged y accept-secret
check "6. a secret-looking file in the staged copy: refused (exit 1), naming the file" \
    sh -c "[ '$ACC_RC' = 1 ] && grep -qF '.ssh/id_ed25519' '$WORK/accept-secret.out'"
check "6. the secret-looking file: its content is not shown, and no request written" \
    sh -c "! grep -q -e placeholder-not-a-key -e 'BEGIN OPENSSH' '$WORK/accept-secret.out' && ! docker exec '$NAME' test -e $STATE/accept-config"
unstage
as_driver 'factoryctl stage config m39' >/dev/null 2>&1 || true
as_driver "mkdir -p $STATE/home-next/Projects && printf 'x\n' > $STATE/home-next/Projects/x"
accept_staged y accept-mount
check "6. something at a mount point (Projects/) in the staged copy: refused (exit 1), naming it" \
    sh -c "[ '$ACC_RC' = 1 ] && grep -q 'mount point.*Projects' '$WORK/accept-mount.out' && ! docker exec '$NAME' test -e $STATE/accept-config"
unstage
as_root "mkdir $TEMPLATE/ms-playwright && printf 'x\n' > $TEMPLATE/ms-playwright/x && chmod 0644 $TEMPLATE/ms-playwright/x"
r0=$(runs)
session mount-root
check "6. something at a mount point (ms-playwright/) put in the template by root: refused naming it" \
    sh -c "head -n1 '$WORK/mount-root.out' | grep -q '^factoryctl: refused.*ms-playwright'"
check "6. at a mount point: no session" [ "$(runs)" = "$r0" ]
as_root "rm -r $TEMPLATE/ms-playwright"
session mount-gone
check "6. removed: ready again" [ "$(first mount-gone)" = "factoryctl: ready" ]

# Row 6, the final review's additions: a template link into ~/Projects, a staged token, and a
# staged accept while a hook is planted in a persistent folder's repository.
as_root "ln -s ../Projects/m39/evil.json $TEMPLATE/.claude/evil.json"
r0=$(runs)
session link-bind
check "6. a template link into ~/Projects put there by root: refused naming it and the bind" \
    sh -c "head -n1 '$WORK/link-bind.out' | grep -q '^factoryctl: refused.*~/.claude/evil.json: a link in the template that reaches the persistent folder ~/Projects'"
check "6. the link into ~/Projects: no session" [ "$(runs)" = "$r0" ]
as_root "rm $TEMPLATE/.claude/evil.json"
as_driver 'factoryctl stage config m39' >/dev/null 2>&1 || true
as_driver "ln -s ../Projects/m39/evil.json $STATE/home-next/.claude/evil.json"
accept_staged y accept-link
check "6. a staged link into ~/Projects: refused (exit 1), naming it, no request written" \
    sh -c "[ '$ACC_RC' = 1 ] && grep -qF '~/.claude/evil.json: a link in the template that reaches the persistent folder ~/Projects' '$WORK/accept-link.out' && ! docker exec '$NAME' test -e $STATE/accept-config"
unstage
# A placeholder token of the Claude Code shape, made here (never a real one).
tok="sk-ant-oat01-$(printf 'Zq7x%.0s' $(seq 12))"
as_driver 'factoryctl stage config m39' >/dev/null 2>&1 || true
as_driver "printf '{\n  \"env\": { \"CLAUDE_CODE_OAUTH_TOKEN\": \"$tok\" }\n}\n' > $STATE/home-next/.claude/settings.json"
accept_staged y accept-token
check "6. a staged file holding an sk-ant- token: refused (exit 1), naming the file" \
    sh -c "[ '$ACC_RC' = 1 ] && grep -qF '~/.claude/settings.json: looks like a secret' '$WORK/accept-token.out'"
check "6. the token: never printed, and no request written" \
    sh -c "! grep -q Zq7x '$WORK/accept-token.out' && ! docker exec '$NAME' test -e $STATE/accept-config"
unstage
as_driver 'factoryctl stage config m39' >/dev/null 2>&1 || true
as_driver "printf '# a staged rule\n' > $STATE/home-next/.claude/rules/staged.md"
accept_staged y accept-unseen
check "6. a staged accept: confirmed (exit 0)" [ "$ACC_RC" = 0 ]
as_builder 'printf "#!/bin/sh\n" > ~/Projects/Repo.x/.git/hooks/post-checkout && chmod +x ~/Projects/Repo.x/.git/hooks/post-checkout'
r0=$(runs)
session unseen
check "6. a hook planted in a bind repository with a staged accept pending: refused naming the hook" \
    sh -c "head -n1 '$WORK/unseen.out' | grep -q '^factoryctl: refused.*changes outside the template were not part of the staged copy: .*Repo.x/.git/hooks/post-checkout (added); accept them first with factoryctl accept config m39 (no staged copy)'"
check "6. the unseen change: no session, the staged rule not installed" \
    sh -c "[ '$(runs)' = '$r0' ] && ! docker exec '$NAME' test -e $TEMPLATE/.claude/rules/staged.md"
withdraw
unstage
as_builder 'rm ~/Projects/Repo.x/.git/hooks/post-checkout'
session unseen-gone
check "6. the hook removed, the request withdrawn: ready again" [ "$(first unseen-gone)" = "factoryctl: ready" ]

# ---------------------------------------------------------------------------------------------
# 3b's rows, adjusted for the template.
as_root "printf '[Service]\nExecStopPost=\n' > '$DROPINS/nopost.conf' && systemctl daemon-reload"
session no-post
as_root "rm '$DROPINS/nopost.conf' && systemctl daemon-reload"
check "12. without ExecStopPost (a drop-in): ready, and no exit line at all" \
    sh -c "[ \"\$(head -n1 '$WORK/no-post.out')\" = 'factoryctl: ready' ] && ! grep -q '^factoryctl: exit' '$WORK/no-post.out'"

as_root 'echo 7 > /etc/stub-claude-exit'
session exit7
as_root 'rm -f /etc/stub-claude-exit'
check "12. the stub exits 7: first line ready" [ "$(first exit7)" = "factoryctl: ready" ]
check "12. the stub exits 7: last line factoryctl: exit 7" [ "$(last exit7)" = "factoryctl: exit 7" ]
check "12. after a session: no process of builder" no_builder_processes

as_builder 'printf "x\n" > Projects/CLAUDE.md'
r0=$(runs)
session above
check "12. CLAUDE.md in the checkout's parent (a bind): refused naming it" \
    sh -c "head -n1 '$WORK/above.out' | grep -q '^factoryctl: refused Claude Code instruction files above.*/home/builder/Projects/CLAUDE.md'"
check "12. CLAUDE.md in the checkout's parent: no session" [ "$(runs)" = "$r0" ]
as_builder 'rm Projects/CLAUDE.md'

as_root "printf '[Service]\nEnvironment=ANTHROPIC_API_KEY=placeholder\n' > '$DROPINS/key.conf' && systemctl daemon-reload"
r0=$(runs)
session apikey
check "12. ANTHROPIC_API_KEY in the unit's environment (a drop-in): refused" \
    starts_with "$(first apikey)" "factoryctl: refused ANTHROPIC_API_KEY is set in the session service's environment"
check "12. ANTHROPIC_API_KEY: no session" [ "$(runs)" = "$r0" ]
as_root "rm '$DROPINS/key.conf' && systemctl daemon-reload"

as_root "ln -s /etc/shadow $TEMPLATE/.claude/rules/x"
r0=$(runs)
session abslink
check "12. a link ~/.claude/rules/x -> /etc/shadow in the template: refused naming the link" \
    first_has abslink "~/.claude/rules/x: a link in the template may point only within"
check "12. a link to /etc/shadow: nothing about the target in the line" \
    sh -c "! head -n1 '$WORK/abslink.out' | grep -q -e shadow -e 'root:'"
check "12. a link to /etc/shadow: no session" [ "$(runs)" = "$r0" ]
as_root "rm $TEMPLATE/.claude/rules/x"

as_root "printf 'b\n' > $TEMPLATE/.claude/rules/b && ln -s b $TEMPLATE/.claude/rules/a"
r0=$(runs)
session rellink
check "12. a link ~/.claude/rules/a -> b in the template: refused as a change until accepted" \
    sh -c "head -n1 '$WORK/rellink.out' | grep -q '^factoryctl: refused the build user.s configuration changed.*~/.claude/rules/a'"
check "12. a link ~/.claude/rules/a -> b, not yet accepted: no session" [ "$(runs)" = "$r0" ]
request=$(accept)
nonce=${request#nonce }
session rellink-accept
withdraw
check "12. a link ~/.claude/rules/a -> b: accepted with an accept" \
    sh -c "head -n1 '$WORK/rellink-accept.out' | grep -q '^factoryctl: accepted $nonce .*~/.claude/rules/a'"
check "12. the session's copy of the template holds the link a -> b" [ "$(act rellink-accept rules-a)" = b ]
session rellink-ready
check "12. a link ~/.claude/rules/a -> b: then ready" [ "$(first rellink-ready)" = "factoryctl: ready" ]

as_root "printf 'c\n' > $TEMPLATE/.claude/rules/c && ln -sfn c $TEMPLATE/.claude/rules/a"
r0=$(runs)
session retarget
check "12. the accepted link retargeted (a -> c): refused naming it" first_has retarget "~/.claude/rules/a (changed)"
check "12. the accepted link retargeted: no session" [ "$(runs)" = "$r0" ]
as_root "ln -sfn b $TEMPLATE/.claude/rules/a && rm $TEMPLATE/.claude/rules/c"

as_builder 'cd Projects/m39 && git worktree add -q ../worktrees/area-01b -b area-01b'
session worktree
check "12. builder runs git worktree add: the next connection is ready" [ "$(first worktree)" = "factoryctl: ready" ]

# The final review's bypass: a new worktree whose .git names its admin dir through /proc/self/cwd
# (root, in /, and git, in the worktree, resolve it differently), with a git dir planted inside
# the worktree whose config runs a program through core.fsmonitor.
as_builder 'cd Projects/m39 && git worktree add -q ../worktrees/area-01 -b area-01 &&
    admin=$HOME/Projects/m39/.git/worktrees/area-01 && wt=$HOME/Projects/worktrees/area-01 &&
    mkdir -p "$wt$admin/objects" "$wt$admin/refs" && cp "$admin/HEAD" "$wt$admin/" &&
    printf "[core]\n\trepositoryformatversion = 0\n\tfsmonitor = touch $HOME/Projects/planted-ran-fsmonitor; false\n" > "$wt$admin/config" &&
    printf "gitdir: /proc/self/cwd%s\n" "$admin" > "$wt/.git"'
r0=$(runs)
session proc-gitdir
check "12. a worktree .git through /proc/self/cwd: refused, naming the planted worktree (the reason may differ from 3b's)" \
    glob "$(first proc-gitdir)" 'factoryctl: refused *worktrees/area-01[!b]*'
check "12. a worktree .git through /proc/self/cwd: no session, nothing planted ran" \
    sh -c "[ '$(runs)' = '$r0' ] && ! docker exec '$NAME' test -e /home/builder/Projects/planted-ran-fsmonitor"
as_builder 'rm -rf Projects/worktrees/area-01 && cd Projects/m39 && git worktree prune && git branch -q -D area-01'
session after-prune
check "12. the planted worktree removed and pruned: ready again" [ "$(first after-prune)" = "factoryctl: ready" ]

r0=$(runs)
connect driver - deadline
check "12. nothing sent: the wrapper refuses" \
    grep -q '^factoryctl: refused cannot read the request: no whole request line within 30 s' "$WORK/deadline.out"
check "12. nothing sent: the connection ends 30 to 31 s after it was made (${ELAPSED} s)" \
    awk -v e="$ELAPSED" 'BEGIN { exit !(e >= 30 && e <= 31) }'
check "12. nothing sent: then the exit line" [ "$(last deadline)" = "factoryctl: exit 1" ]
check "12. nothing sent: no session" [ "$(runs)" = "$r0" ]

# ---------------------------------------------------------------------------------------------
# doctor over the socket, in the same fresh home. Only the signing check can pass here (no
# network, placeholder tokens, a stand-in server that greets nobody as GitHub does).
connect driver 'doctor m39' doctor
check "C4. doctor over the socket: signing with the imported key passes" has doctor "✓ signing"
check "F3. doctor over the socket: gh login fails with a placeholder token and no network" has doctor "✗ gh login: "

# C5: the root step's time with ~/Projects holding a node_modules of 100,000 entries, the root
# step run by hand as root (outside the unit: it reads the same real folders).
root_step_time() {
    in_c bash -c 't0=$(date +%s.%N); env -i FACTORYCTL_BUILD=m39 PATH=/usr/bin /usr/bin/factoryctl session --fingerprint > /tmp/rs.out 2>&1; rc=$?; t1=$(date +%s.%N);
        printf "%s exit %s: %s\n" "$(awk -v a=$t0 -v b=$t1 "BEGIN { printf \"%.2f s\", b - a }")" "$rc" "$(head -n1 /tmp/rs.out)"'
}
say "   the root step by hand, ~/Projects as it is: $(root_step_time); $(root_step_time); $(root_step_time)"
as_builder 'set -e; mkdir -p Projects/big/node_modules; cd Projects/big/node_modules;
    seq -f "pkg%05g" 1 10000 | xargs mkdir;
    for f in index.js package.json README.md LICENSE a.js b.js c.js d.js e.js; do
        seq -f "pkg%05g/$f" 1 10000 | xargs touch; done'
entries=$(as_builder 'find Projects/big/node_modules -mindepth 1 | wc -l')
all=$(as_builder 'find Projects | wc -l')
say "   ~/Projects/big/node_modules: $entries entries; ~/Projects: $all"
t_big="$(root_step_time); $(root_step_time); $(root_step_time)"
say "   the root step by hand, with it: $t_big"
check "C5. with a node_modules of 100,000 entries in ~/Projects: the root step is ready (three runs)" \
    glob "$t_big" '*exit 0: factoryctl: ready; *exit 0: factoryctl: ready; *exit 0: factoryctl: ready'
session big
say "   a whole session with it (client): ${ELAPSED} s"
check "C5. a session with it: ready" [ "$(first big)" = "factoryctl: ready" ]
as_builder 'rm -rf Projects/big'

# Row 7, everywhere: no secret in the template, the driver's state (the event log among it) or
# anything a connection received.
docker exec "$NAME" cat /root/secret-lines >"$WORK/secret-lines"
leaked=$(in_c sh -c "grep -rlF -f /root/secret-lines $TEMPLATE /etc/factoryctl/templates /home/driver/.local/state/factoryctl 2>/dev/null || true")
check "7. no token or key in the template or the driver's state (the event log)" [ -z "$leaked" ]
check "7. no token or key in anything a connection received" \
    sh -c "! grep -lF -f '$WORK/secret-lines' '$WORK'/*.out"
check "after every session: no process of builder" no_builder_processes

say "   warnings in the journal about the session units:"
in_c journalctl --no-pager -q -p warning -u 'factoryctl-session-m39*' | sed 's/^/   | /' || true

# ---------------------------------------------------------------------------------------------
# Row 13: a real claude with a real long-lived token, only when asked. The token goes from its
# file into the credentials folder by stdin, and is never printed.
if [ -n "$REAL_TOKEN" ]; then
    say "== row 13: a real claude"
    docker cp "$REAL_CLAUDE" "$NAME:/usr/local/bin/claude"
    as_root 'chown root:root /usr/local/bin/claude && chmod 0755 /usr/local/bin/claude && rm -f /etc/stub-claude-actions /etc/stub-claude-exit'
    docker exec -i "$NAME" sh -c "umask 077 && cat > $CREDS/claude-token" <"$REAL_TOKEN"
    say "   claude: $(in_c /usr/local/bin/claude --version 2>&1 | head -n1)"
    session real
    check "13. a real claude: ready, a result line, exit 0" \
        sh -c "[ \"\$(head -n1 '$WORK/real.out')\" = 'factoryctl: ready' ] && grep -q '\"type\":\"result\"' '$WORK/real.out' && [ \"\$(tail -n1 '$WORK/real.out')\" = 'factoryctl: exit 0' ]"
    connect driver 'doctor m39' real-doctor
    check "13. doctor with the real token: claude login passes" has real-doctor "✓ claude login"
    check "13. no process of builder after" no_builder_processes
fi

say "== $PASSES passed, $FAILS failed"
[ "$FAILS" = 0 ]
