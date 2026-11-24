#!/usr/bin/env bash
# The session service under systemd, in a container (plan 3b, Task 7). Builds the release
# binary, renders the units with factoryctl's own `units` module, builds an Ubuntu 26.04 image
# running systemd, starts it privileged with its own cgroup namespace, and checks each row,
# printing PASS or FAIL and the raw lines each connection received. Exits 1 on any FAIL.
# Not part of `cargo test`. Needs Docker; see README.md.
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../.." && pwd)
IMAGE=factoryctl-session-test
NAME=factoryctl-session-test-$$
SOCK=/run/factoryctl/session-m39.sock
STATE=/home/driver/.local/state/factoryctl/m39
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
as_builder() { docker exec -u builder -w /home/builder "$NAME" sh -c "$1"; }
as_driver() { docker exec -u driver -w /home/driver "$NAME" sh -c "$1"; }

# ---------------------------------------------------------------------------------------------
say "== building the release binary"
cargo build --release --quiet --manifest-path "$REPO/Cargo.toml"

CTX=$WORK/ctx
mkdir -p "$CTX"
cp "$REPO/target/release/factoryctl" "$CTX/factoryctl"

# The build's config: placeholders only, every setting a build needs.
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
read_only_binds = {}

[content_repositories]

[notify]
method = "none"

[doctor]
checks = []

[paths]
state = "~/.local/state/factoryctl"
EOF

say "== rendering the units with factoryctl::units"
RENDER=$WORK/render
mkdir -p "$RENDER/src"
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
    std::fs::write(out.join("factoryctl-session-m39.socket"), render_socket(&cfg).unwrap()).unwrap();
    std::fs::write(
        out.join("factoryctl-session-m39@.service"),
        render_service(&cfg, &home, 1001, 1002, &["claude-token".to_string()]).unwrap(),
    )
    .unwrap();
}
EOF
CARGO_TARGET_DIR="$REPO/target/container-render" \
    cargo run --quiet --manifest-path "$RENDER/Cargo.toml" -- "$CTX" "$CTX"

say "== building the image"
docker build --quiet -t "$IMAGE" -f "$HERE/Dockerfile" "$CTX" >/dev/null

say "== starting systemd in the container"
docker run -d --name "$NAME" --privileged --cgroupns=private "$IMAGE" >/dev/null
for _ in $(seq 1 60); do
    state=$(in_c systemctl is-system-running 2>/dev/null || true)
    case $state in running | degraded) break ;; esac
    sleep 1
done
say "versions: $(in_c sh -c '. /etc/os-release; echo "$PRETTY_NAME"'); $(in_c systemctl --version | head -1); $(in_c git --version); $(in_c factoryctl version)"
say "system state: $state"

# connect <user> <request|-> <name>: one connection to the socket as <user>, sending the request
# line (or nothing at all, with "-", holding the connection open), raw reply kept in
# $WORK/<name>.out, and the seconds the client ran in $ELAPSED. Then waits until no instance of
# the service is left; if one is still there after 15 s, that is a FAIL.
ELAPSED=0
connect() {
    local user=$1 request=$2 name=$3 client t0 t1 gone=no
    if [ "$request" = "-" ]; then
        # stdin stays open and empty; socat ends 0.1 s after the service closes the connection
        client="timeout 120 socat -t 0.1 - UNIX-CONNECT:$SOCK < <(sleep 60)"
    else
        client="printf '%s\n' '$request' | timeout 120 socat -t 60 - UNIX-CONNECT:$SOCK"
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
    say "   ${name}: received (client ran ${ELAPSED} s):"
    sed 's/^/   | /' "$WORK/$name.out"
    [ "$gone" = yes ] || fail "${name}: an instance of the service was still there 15 s after the connection ended"
}
first() { head -n1 "$WORK/$1.out"; }
last() { tail -n1 "$WORK/$1.out"; }
has() { grep -qF -- "$2" "$WORK/$1.out"; }
runs() { as_builder 'cat ~/stub-runs.log 2>/dev/null | wc -l'; }
starts_with() { case $1 in "$2"*) return 0 ;; *) return 1 ;; esac; }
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
session() { connect driver 'session m39 00' "$1"; }

# ---------------------------------------------------------------------------------------------
say "== rows"

# A second ExecStopPost=+ (after factoryctl's own), which writes what systemd gave it to a file.
as_root "mkdir -p '$DROPINS' && printf '[Service]\nExecStopPost=+/bin/sh -c \"env > /run/stoppost-env\"\n' > '$DROPINS/env.conf' && systemctl daemon-reload"

perms=$(in_c stat -c '%A %U %G' "$SOCK")
say "   socket: $perms"
check "the socket is srw-rw---- root factoryctl-drivers" [ "$perms" = "srw-rw---- root factoryctl-drivers" ]

connect builder 'session m39 00' builder
check "a connection as builder: Permission denied" has builder "Permission denied"

r0=$(runs)
session no-baseline
check "no baseline: first line refused no baseline" \
    starts_with "$(first no-baseline)" "factoryctl: refused no baseline: run \`factoryctl accept config m39\`"
check "no baseline: no session" [ "$(runs)" = "$r0" ]
env_refused=$(stoppost_env)
say "   ExecStopPost's environment after the refusal: $env_refused"
check "after a refusal (ExecStartPre= failed): ExecStopPost sees SERVICE_RESULT=exit-code, no EXIT_CODE or EXIT_STATUS" \
    [ "$env_refused" = "SERVICE_RESULT=exit-code " ]

request=$(accept)
nonce=${request#nonce }
session first-accept
check "accept config, then a connection: accepted <the nonce> first baseline" \
    [ "$(first first-accept)" = "factoryctl: accepted $nonce first baseline" ]
base=$(in_c stat -c '%U %a' /var/lib/factoryctl/m39/baseline.json 2>&1)
dir=$(in_c stat -c '%U %a' /var/lib/factoryctl/m39 2>&1)
say "   baseline: $base; its folder: $dir"
check "the baseline file exists, root 0600 (its folder root 0700)" \
    [ "$base $dir" = "root 600 root 700" ]

r0=$(runs)
session reused
check "the same accept request again: refused, already used" \
    starts_with "$(first reused)" "factoryctl: refused this accept request was already used"
check "the same accept request again: no session" [ "$(runs)" = "$r0" ]
withdraw

r0=$(runs)
session ready
check "nothing changed: first line ready" [ "$(first ready)" = "factoryctl: ready" ]
check "nothing changed: the stub's two lines" \
    sh -c "grep -q '\"subtype\":\"init\",\"uid\":$(in_c id -u builder),\"user\":\"builder\",\"cwd\":\"/home/builder/Projects/m39\"' '$WORK/ready.out' && grep -qF '\"result\":\"stub\"' '$WORK/ready.out'"
check "nothing changed: housekeeping's line carries git's whole message" \
    has ready "housekeeping: git fetch --prune origin failed (exit 128): fatal: 'origin' does not appear to be a git repository / fatal: Could not read from remote repository. / Please make sure you have the correct access rights / and the repository exists."
check "nothing changed: the session ran once, as builder" [ "$(runs)" = "$((r0 + 1))" ]
check "nothing changed: last line factoryctl: exit 0" [ "$(last ready)" = "factoryctl: exit 0" ]
env_ready=$(stoppost_env)
say "   ExecStopPost's environment after the session: $env_ready"
check "after a session that exited 0: ExecStopPost sees EXIT_CODE=exited EXIT_STATUS=0 SERVICE_RESULT=success" \
    [ "$env_ready" = "EXIT_CODE=exited EXIT_STATUS=0 SERVICE_RESULT=success " ]
check "nothing changed: exactly one exit line (the wrapper prints none)" \
    [ "$(grep -c '^factoryctl: exit' "$WORK/ready.out")" = 1 ]
check "after a session: no process of builder (the stub left one)" no_builder_processes

# The same session with ExecStopPost= emptied by a drop-in: no exit line, so it is ExecStopPost's.
as_root "printf '[Service]\nExecStopPost=\n' > '$DROPINS/nopost.conf' && systemctl daemon-reload"
session no-post
as_root "rm '$DROPINS/nopost.conf' && systemctl daemon-reload"
check "without ExecStopPost (a drop-in): ready, and no exit line at all" \
    sh -c "[ \"\$(head -n1 '$WORK/no-post.out')\" = 'factoryctl: ready' ] && ! grep -q '^factoryctl: exit' '$WORK/no-post.out'"

as_root 'echo 7 > /etc/stub-claude-exit'
session exit7
as_root 'rm -f /etc/stub-claude-exit'
check "the stub exits 7: first line ready" [ "$(first exit7)" = "factoryctl: ready" ]
check "the stub exits 7: last line factoryctl: exit 7" [ "$(last exit7)" = "factoryctl: exit 7" ]
check "after a session: no process of builder" no_builder_processes

as_builder 'cp -p .claude/settings.json /tmp/settings.json.keep; printf "{\"hooks\":{}}\n" > .claude/settings.json'
r0=$(runs)
session settings
check "builder edits ~/.claude/settings.json: refused naming it" \
    sh -c "head -n1 '$WORK/settings.out' | grep -q '^factoryctl: refused the build user.s configuration changed.*~/.claude/settings.json'"
check "builder edits ~/.claude/settings.json: no session" [ "$(runs)" = "$r0" ]
as_builder 'cp -p /tmp/settings.json.keep .claude/settings.json'

as_builder 'printf "x\n" > Projects/CLAUDE.md'
r0=$(runs)
session above
check "CLAUDE.md in the checkout's parent: refused naming it" \
    sh -c "head -n1 '$WORK/above.out' | grep -q '^factoryctl: refused Claude Code instruction files above.*/home/builder/Projects/CLAUDE.md'"
check "CLAUDE.md in the checkout's parent: no session" [ "$(runs)" = "$r0" ]
as_builder 'rm Projects/CLAUDE.md'

as_root "printf '[Service]\nEnvironment=ANTHROPIC_API_KEY=placeholder\n' > '$DROPINS/key.conf' && systemctl daemon-reload"
r0=$(runs)
session apikey
check "ANTHROPIC_API_KEY in the unit's environment (a drop-in): refused" \
    starts_with "$(first apikey)" "factoryctl: refused ANTHROPIC_API_KEY is set in the session service's environment"
check "ANTHROPIC_API_KEY: no session" [ "$(runs)" = "$r0" ]
as_root "rm '$DROPINS/key.conf' && systemctl daemon-reload"

as_builder 'ln -s /etc/shadow .claude/rules/x'
r0=$(runs)
session abslink
check "a link ~/.claude/rules/x -> /etc/shadow: refused naming the link" \
    sh -c "head -n1 '$WORK/abslink.out' | grep -qF '~/.claude/rules/x: a link in the build user'\''s configuration may point only within ~/.claude/rules'"
check "a link to /etc/shadow: nothing about the target in the line" \
    sh -c "! head -n1 '$WORK/abslink.out' | grep -q -e shadow -e 'root:'"
check "a link to /etc/shadow: no session" [ "$(runs)" = "$r0" ]
as_builder 'rm .claude/rules/x'

as_builder 'printf "b\n" > .claude/rules/b && ln -s b .claude/rules/a'
r0=$(runs)
session rellink
check "a link ~/.claude/rules/a -> b: refused as a change until accepted" \
    sh -c "head -n1 '$WORK/rellink.out' | grep -q '^factoryctl: refused the build user.s configuration changed.*~/.claude/rules/a' && ! grep -q settings.json '$WORK/rellink.out'"
check "a link ~/.claude/rules/a -> b, not yet accepted: no session" [ "$(runs)" = "$r0" ]
request=$(accept)
nonce=${request#nonce }
session rellink-accept
withdraw
check "a link ~/.claude/rules/a -> b: accepted with an accept" \
    sh -c "head -n1 '$WORK/rellink-accept.out' | grep -q '^factoryctl: accepted $nonce .*~/.claude/rules/a'"
session rellink-ready
check "a link ~/.claude/rules/a -> b: then ready" [ "$(first rellink-ready)" = "factoryctl: ready" ]

# The accepted link retargeted to another file in its item: a change of its target.
as_builder 'printf "c\n" > .claude/rules/c && ln -sfn c .claude/rules/a'
r0=$(runs)
session retarget
check "the accepted link retargeted (a -> c): refused naming it" \
    sh -c "head -n1 '$WORK/retarget.out' | grep -qF '~/.claude/rules/a (changed)'"
check "the accepted link retargeted: no session" [ "$(runs)" = "$r0" ]
as_builder 'ln -sfn b .claude/rules/a && rm .claude/rules/c'

as_builder 'cd Projects/m39 && git worktree add -q ../worktrees/area-00 -b area-00'
session worktree
check "builder runs git worktree add: the next connection is ready" \
    [ "$(first worktree)" = "factoryctl: ready" ]

# The final review's bypass: a new worktree whose .git names its admin dir through /proc/self/cwd
# (root, in /, and git, in the worktree, resolve it differently), with a git dir planted inside
# the worktree whose config runs a program through core.fsmonitor.
as_builder 'cd Projects/m39 && git worktree add -q ../worktrees/area-01 -b area-01 &&
    admin=$HOME/Projects/m39/.git/worktrees/area-01 && wt=$HOME/Projects/worktrees/area-01 &&
    mkdir -p "$wt$admin/objects" "$wt$admin/refs" && cp "$admin/HEAD" "$wt$admin/" &&
    printf "[core]\n\trepositoryformatversion = 0\n\tfsmonitor = touch $HOME/pwned; false\n" > "$wt$admin/config" &&
    printf "gitdir: /proc/self/cwd%s\n" "$admin" > "$wt/.git"'
r0=$(runs)
session proc-gitdir
check "a worktree .git through /proc/self/cwd: refused naming it" \
    sh -c "head -n1 '$WORK/proc-gitdir.out' | grep -qF 'worktree:area-01/.git: it must hold exactly the line'"
ran=$(runs)
planted=$(in_c sh -c 'if test -e /home/builder/pwned; then echo ran; else echo none; fi')
check "a worktree .git through /proc/self/cwd: no session" [ "$ran" = "$r0" ]
check "a worktree .git through /proc/self/cwd: nothing planted ran" [ "$planted" = none ]
as_builder 'rm -rf Projects/worktrees/area-01 && cd Projects/m39 && git worktree prune && git branch -q -D area-01'
session after-prune
check "the planted worktree removed and pruned: ready again" \
    [ "$(first after-prune)" = "factoryctl: ready" ]

r0=$(runs)
connect driver - deadline
check "nothing sent: the wrapper refuses" \
    grep -q '^factoryctl: refused cannot read the request: no whole request line within 30 s' "$WORK/deadline.out"
check "nothing sent: the connection ends 30 to 31 s after it was made (${ELAPSED} s)" \
    awk -v e="$ELAPSED" 'BEGIN { exit !(e >= 30 && e <= 31) }'
check "nothing sent: then the exit line" [ "$(last deadline)" = "factoryctl: exit 1" ]
check "nothing sent: no session" [ "$(runs)" = "$r0" ]
check "after every session: no process of builder" no_builder_processes

say "== $PASSES passed, $FAILS failed"
[ "$FAILS" = 0 ]
