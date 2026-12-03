#!/usr/bin/env bash
# Inside the container (run.sh starts it, as root, with no network): the stand-in for
# api.anthropic.com, and each row asked for, run with the `claude` binary mounted at /cc/claude as
# the user `probe`, with a fake token only. Each row's raw answer goes to /evidence/<row>/:
# stdout.jsonl (Claude Code's stream-json), stderr.txt, requests.log (what the stand-in was asked)
# and meta (the exit code, the seconds it took, the claude processes left). Started from the
# 2026-12-01 probe's run.sh, t1.sh, t2.sh and o*.sh.
set -uo pipefail

FAKE_TOKEN=sk-ant-oat01-fake-token-for-the-stand-in
id probe >/dev/null 2>&1 || useradd -m probe
cd /tmp
openssl req -x509 -newkey rsa:2048 -nodes -keyout k.pem -out c.pem -days 2 \
    -subj /CN=api.anthropic.com -addext 'subjectAltName=DNS:api.anthropic.com' \
    -addext 'basicConstraints=critical,CA:TRUE' 2>/dev/null
chmod 644 c.pem
cp /etc/hosts /tmp/hosts.orig
SERVER=

hosts_on() { cat /tmp/hosts.orig >/etc/hosts; echo '127.0.0.1 api.anthropic.com' >>/etc/hosts; }
hosts_off() { cat /tmp/hosts.orig >/etc/hosts; }
server_on() {
    hosts_on
    if [ -z "$SERVER" ]; then
        echo ok >/tmp/mode
        python3 -I /probe/server.py &
        SERVER=$!
        for _ in $(seq 1 20); do
            python3 -I -c 'import socket;socket.create_connection(("127.0.0.1",443),1)' 2>/dev/null && break
            sleep 0.5
        done
    fi
}
server_off() {
    if [ -n "$SERVER" ]; then kill "$SERVER" 2>/dev/null; wait "$SERVER" 2>/dev/null; SERVER=; fi
}

# forced <settings mode>: managed settings that require the organisation's settings to load
# (`forceRemoteSettingsRefresh`, as `factoryctl init settings` writes it, 0.2.0 Task 13), and the
# stand-in answering their fetch as <settings mode> (server.py); unforced undoes both.
forced() {
    install -d -m 0755 /etc/claude-code
    printf '%s\n' '{"forceRemoteSettingsRefresh": true}' >/etc/claude-code/managed-settings.json
    chmod 0644 /etc/claude-code/managed-settings.json
    echo "$1" >/tmp/settings-mode
}
unforced() { rm -f /etc/claude-code/managed-settings.json /tmp/settings-mode; }

# run_row <row> <limit seconds> <mode…> -- <env…>: one `claude -p` session.
run_row() {
    local row=$1 limit=$2
    shift 2
    local m=()
    while [ "$1" != -- ]; do m+=("$1"); shift; done
    shift
    local dir=/evidence/$row
    mkdir -p "$dir"
    echo "${m[*]}" >/tmp/mode
    : >/tmp/requests.log
    rm -f /tmp/count /tmp/stdin-block-*.txt
    rm -rf /home/probe/.claude /home/probe/.claude.json /home/probe/.claude.json.* /home/probe/work
    install -d -o probe -g probe /home/probe/work
    local token=${TOKEN-$FAKE_TOKEN}
    local s rc
    s=$(date +%s.%N)
    runuser -u probe -- env -i HOME=/home/probe PATH=/usr/bin:/bin \
        ${token:+CLAUDE_CODE_OAUTH_TOKEN=$token} NODE_EXTRA_CA_CERTS=/tmp/c.pem "$@" \
        sh -c 'cd /home/probe/work && exec timeout -s TERM "$0" /cc/claude -p "say hello" --dangerously-skip-permissions --setting-sources user --output-format stream-json --verbose' "$limit" \
        <"${STDIN:-/dev/null}" >"$dir/stdout.jsonl" 2>"$dir/stderr.txt"
    rc=$?
    local e left
    e=$(python3 -I -c "import time;print(round(time.time()-$s,1))")
    sleep 1
    left=$(pgrep -u probe -c -f /cc/claude || true)
    cp /tmp/requests.log "$dir/requests.log"
    if [ -n "${STDIN:-}" ]; then
        cp "$STDIN" "$dir/stdin.txt"
        if [ -f /tmp/stdin-block-1.txt ]; then
            cp /tmp/stdin-block-1.txt "$dir/stdin-block.txt"
            printf '%s %s\n' "$(sha256sum < /tmp/stdin-block-1.txt | cut -c1-64)" "$(wc -c < /tmp/stdin-block-1.txt)" >"$dir/stdin-block.sha256"
        fi
    fi
    {
        echo "mode: ${m[*]}"
        echo "env: $*"
        echo "exit: $rc"
        echo "seconds: $e"
        echo "limit: $limit"
        echo "claude processes left: $left"
    } >"$dir/meta"
    pkill -u probe 2>/dev/null || true
    echo "## $row: exit $rc, ${e}s, requests: $(grep -c '/v1/messages' /tmp/requests.log)"
}

# auth_status <row> <token>: `claude auth status`, as the server's check runs it.
auth_status() {
    local row=$1 token=$2 dir=/evidence/$1 rc
    mkdir -p "$dir"
    : >/tmp/requests.log
    rm -rf /home/probe/.claude /home/probe/.claude.json
    runuser -u probe -- env -i HOME=/home/probe PATH=/usr/bin:/bin \
        ${token:+CLAUDE_CODE_OAUTH_TOKEN=$token} NODE_EXTRA_CA_CERTS=/tmp/c.pem \
        timeout 40 /cc/claude auth status </dev/null >"$dir/stdout.jsonl" 2>"$dir/stderr.txt"
    rc=$?
    cp /tmp/requests.log "$dir/requests.log"
    printf 'mode: auth status\nexit: %s\n' "$rc" >"$dir/meta"
    echo "## $row: exit $rc"
}

# doctor_call <row> <auth|org>: one of the build user's doctor calls of `claude`, as
# src/service/wrapper.rs runs them (0.2.0, Task 13's fix round): `claude auth status`, or `claude
# doctor` in an empty home, each from `/`, stdin /dev/null, with the token and the system PATH;
# with the managed settings `forced` by the caller. Saved: stdout and stderr (`claude doctor`'s
# lines only those naming the managed settings or the organisation's policy: the rest describes
# the machine), meta (exit, seconds, the start and end in milliseconds), `files` (what is under the home
# after it, which was emptied first: names only) and, for `org`, the two files the organisation policy row reads,
# under home/.claude/.
doctor_call() {
    local row=$1 what=$2 dir=/evidence/$1 rc s0 s1
    mkdir -p "$dir"
    : >/tmp/requests.log
    # A fresh home, as the doctor's unit has: nothing of an earlier row (a `.claude.json.lock`
    # left by one made `claude doctor` skip writing the organisation's settings).
    pkill -u probe 2>/dev/null || true
    rm -rf /home/probe/.claude /home/probe/.claude.json /home/probe/.claude.json.* /home/probe/work
    s0=$(date +%s%3N)
    if [ "$what" = auth ]; then
        runuser -u probe -- env -i HOME=/home/probe PATH=/usr/bin:/bin \
            CLAUDE_CODE_OAUTH_TOKEN=$FAKE_TOKEN NODE_EXTRA_CA_CERTS=/tmp/c.pem \
            sh -c 'cd / && exec timeout 60 /cc/claude auth status' </dev/null >"$dir/stdout.jsonl" 2>"$dir/stderr.txt"
        rc=$?
    else
        runuser -u probe -- env -i HOME=/home/probe PATH=/usr/bin:/bin \
            CLAUDE_CODE_OAUTH_TOKEN=$FAKE_TOKEN NODE_EXTRA_CA_CERTS=/tmp/c.pem \
            sh -c 'cd / && exec timeout 60 /cc/claude doctor' </dev/null >/tmp/doctor-out.txt 2>/tmp/doctor-err.txt
        rc=$?
        grep -iE 'managed settings|organi[sz]ation policy' /tmp/doctor-out.txt >"$dir/stdout.jsonl" || true
        grep -iE 'managed settings|organi[sz]ation|remote' /tmp/doctor-err.txt >"$dir/stderr.txt" || true
    fi
    s1=$(date +%s%3N)
    (cd /home/probe && find . -path ./work -prune -o -print 2>/dev/null | sed 's/backup\.[0-9]*$/backup.<ms>/; s/1p_failed_events\..*$/1p_failed_events.<ids>.json/' | sort) >"$dir/files"
    if [ "$what" = org ]; then
        mkdir -p "$dir/home/.claude"
        for f in remote-settings.json remote-settings.json.synced-at; do
            [ -f "/home/probe/.claude/$f" ] && cp "/home/probe/.claude/$f" "$dir/home/.claude/$f"
        done
    fi
    cp /tmp/requests.log "$dir/requests.log"
    printf 'mode: %s, settings %s\nexit: %s\nseconds: %s\nstart-ms: %s\nend-ms: %s\n' "$what" "$(cat /tmp/settings-mode 2>/dev/null || echo 404)" \
        "$rc" "$(awk -v a="$s0" -v b="$s1" 'BEGIN { printf "%.1f", (b - a) / 1000 }')" "$s0" "$s1" >"$dir/meta"
    echo "## $row: exit $rc"
}

# doctor_order <row>: the build user's doctor's two `claude` calls in its order since Task 13's
# fix round 2, twelve times, each time in an emptied home: `claude doctor` first (the
# `organisation policy` row), then `claude auth status` (`claude login`), as doctor_call runs
# each. The earlier order left `remote-settings.json` from `auth status` in 8 of 12 runs (4 with
# the key), which fails the row. Saved per run under <n>/: meta (whether either file was there
# before `claude doctor`, its exit, start and end in ms; `auth status`'s exit), the two files
# under home/.claude/, and `auth status`'s answer as auth.json.
doctor_order() {
    local row=$1 dir=/evidence/$1 n d0 d1 drc arc before
    mkdir -p "$dir"
    : >/tmp/requests.log
    local E="env -i HOME=/home/probe PATH=/usr/bin:/bin CLAUDE_CODE_OAUTH_TOKEN=$FAKE_TOKEN NODE_EXTRA_CA_CERTS=/tmp/c.pem"
    for n in $(seq 1 12); do
        pkill -u probe 2>/dev/null || true
        rm -rf /home/probe/.claude /home/probe/.claude.json /home/probe/.claude.json.* /home/probe/work
        mkdir -p "$dir/$n/home/.claude"
        before=$(ls -A /home/probe/.claude 2>/dev/null | grep -c '^remote-settings' || true)
        d0=$(date +%s%3N)
        runuser -u probe -- $E sh -c 'cd / && exec timeout 60 /cc/claude doctor' </dev/null >/dev/null 2>&1
        drc=$?
        d1=$(date +%s%3N)
        for f in remote-settings.json remote-settings.json.synced-at; do
            [ -f "/home/probe/.claude/$f" ] && cp "/home/probe/.claude/$f" "$dir/$n/home/.claude/$f"
        done
        runuser -u probe -- $E sh -c 'cd / && exec timeout 60 /cc/claude auth status' </dev/null >"$dir/$n/auth.json" 2>/dev/null
        arc=$?
        printf 'files before: %s\ndoctor exit: %s\nstart-ms: %s\nend-ms: %s\nauth exit: %s\n' \
            "$before" "$drc" "$d0" "$d1" "$arc" >"$dir/$n/meta"
        sleep 0.5
    done
    cp /tmp/requests.log "$dir/requests.log"
    : >"$dir/stdout.jsonl"
    printf 'mode: order, settings %s\nexit: 0\n' "$(cat /tmp/settings-mode 2>/dev/null || echo 404)" >"$dir/meta"
    echo "## $row: 12 runs"
}

# The owner's rulings as factoryctl hands them on `claude`'s stdin (Task 16): a JSON body with
# quotes, newlines and non-ASCII; and one of 131072 bytes, the most a request takes.
printf '%s' '[{"id":101,"text":"Use the \"second\" design.\nÜber ✓ MARKER-STDIN-4421"}]' >/tmp/stdin-small.txt
python3 -I -c '
import json
t = "MARKER-STDIN-LARGE " + "x" * 200000
n = 131072 - len(json.dumps([{"id": 7, "text": ""}], separators=(",", ":")))
body = json.dumps([{"id": 7, "text": t[:n]}], separators=(",", ":"))
open("/tmp/stdin-large.txt", "w").write(body)
'
chmod 0644 /tmp/stdin-small.txt /tmp/stdin-large.txt
day() { echo $(($(date +%s) + 86400)); }
soon() { echo $(($(date +%s) + 30)); }
W=CLAUDE_CODE_RETRY_WATCHDOG=1

/cc/claude --version >/evidence/version.txt 2>&1 || true
echo "claude: $(cat /evidence/version.txt)"

for row in "$@"; do
    server_on
    case $row in
    ok) run_row ok 60 ok -- ;;
    weekly) run_row weekly 60 weekly "$(day)" -- ;;
    fivehour) run_row fivehour 60 fivehour "$(day)" -- ;;
    weekly-extra-off) run_row weekly-extra-off 60 weekly "$(day)" overage_not_provisioned -- ;;
    spend) run_row spend 60 spend "$(day)" -- ;;
    spend-alone) run_row spend-alone 60 spendalone -- ;;
    busy) run_row busy 540 plain429 -- ;;
    500) run_row 500 540 500 -- ;;
    529) run_row 529 540 529 -- ;;
    refused) server_off; run_row refused 540 ok -- ;;
    nodns) server_off; hosts_off; run_row nodns 540 ok -- ;;
    401) run_row 401 60 401 -- ;;
    revoked) run_row revoked 60 revoked -- ;;
    notoken) TOKEN='' run_row notoken 60 ok -- ;;
    orgoff) run_row orgoff 60 orgoff -- ;;
    hold) run_row hold 60 hold -- ;;
    credit) run_row credit 60 credit -- ;;
    model) run_row model 60 model -- ;;
    after-ok) run_row after-ok 60 after1 ok -- ;;
    after-weekly) run_row after-weekly 60 after1 weekly "$(day)" -- ;;
    after-401) run_row after-401 60 after1 401 -- ;;
    after-500) run_row after-500 540 after1 500 -- ;;
    after-drop) run_row after-drop 540 after1 drop -- ;;
    after-credit) run_row after-credit 60 after1 credit -- ;;
    auth-status-ok) auth_status auth-status-ok "$FAKE_TOKEN" ;;
    auth-status-nonet) server_off; hosts_off; auth_status auth-status-nonet "$FAKE_TOKEN" ;;
    auth-status-notoken) auth_status auth-status-notoken '' ;;
    settings-500) forced 500; run_row settings-500 180 ok --; unforced ;;
    settings-401) forced 401; run_row settings-401 180 401 --; unforced ;;
    settings-notoken) forced 404; TOKEN='' run_row settings-notoken 60 ok --; unforced ;;
    settings-ok) forced 404; run_row settings-ok 60 ok --; unforced ;;
    settings-stall) forced stall; run_row settings-stall 300 ok --; unforced ;;
    doctor-auth-404) forced 404; doctor_call doctor-auth-404 auth; unforced ;;
    doctor-auth-500) forced 500; doctor_call doctor-auth-500 auth; unforced ;;
    doctor-org-404) forced 404; doctor_call doctor-org-404 org; unforced ;;
    doctor-org-nokey) doctor_call doctor-org-nokey org ;;
    doctor-order-nokey) doctor_order doctor-order-nokey ;;
    doctor-order-404) forced 404; doctor_order doctor-order-404; unforced ;;
    doctor-org-500) forced 500; doctor_call doctor-org-500 org; unforced ;;
    stdin-small) STDIN=/tmp/stdin-small.txt run_row stdin-small 60 ok -- ;;
    stdin-large) STDIN=/tmp/stdin-large.txt run_row stdin-large 60 ok -- ;;
    w1) run_row w1 100 weekly "$(soon)" overage_not_provisioned -- $W ;;
    w2) run_row w2 100 weekly "$(soon)" org_level_disabled_until -- $W ;;
    w3) run_row w3 100 weekly "$(day)" overage_not_provisioned -- $W CLAUDE_CODE_RETRY_WATCHDOG_MAX_USAGE_LIMIT_WAIT_MS=10000 ;;
    w4) run_row w4 25 weekly "$(day)" overage_not_provisioned -- $W ;;
    w5) run_row w5 25 plain429 -- $W ;;
    w6) run_row w6 100 401 -- $W ;;
    w7) run_row w7 40 500 -- $W ;;
    *) echo "unknown row $row" >&2 ;;
    esac
    server_off
done
