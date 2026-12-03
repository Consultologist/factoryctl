#!/usr/bin/env bash
# Claude Code's real endings, against a stand-in for api.anthropic.com (0.2.0, Task 11; see
# README.md). Runs the given `claude` binary in containers with no network and a fake token
# only, one session per row (rows.sh, with server.py as the service), saves each raw answer under
# evidence/<version>/<row>/, and checks every row against factoryctl's own reading of it
# (`factoryctl::session::session_end`) and against what the row is known to give. Exits 1 on any
# FAIL. Not part of `cargo test`; never downloads anything (the image is tests/container's).
#
#   tests/claude-api/run.sh <path of a claude binary> [row …]
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../.." && pwd)
IMAGE=factoryctl-session-test

if [ $# -lt 1 ]; then
    echo "usage: $0 <path of a claude binary> [row …]" >&2
    exit 2
fi
CLAUDE=$(readlink -f "$1")
shift
if [ ! -f "$CLAUDE" ] || [ "$(head -c 4 "$CLAUDE" | od -An -c | tr -d ' ')" != '177ELF' ]; then
    echo "$CLAUDE: give the native claude binary (an ELF file)" >&2
    exit 2
fi
if ! docker image inspect "$IMAGE" >/dev/null 2>&1; then
    echo "the image $IMAGE is missing: run tests/container/run.sh once, which builds it" >&2
    exit 2
fi

FAST=(ok weekly fivehour weekly-extra-off spend spend-alone 401 revoked notoken orgoff hold credit
    model after-ok after-weekly after-401 after-credit auth-status-ok auth-status-nonet auth-status-notoken
    stdin-small stdin-large settings-ok settings-500 settings-401 settings-notoken
    doctor-auth-404 doctor-auth-500 doctor-org-nokey doctor-org-404 doctor-org-500
    doctor-order-nokey doctor-order-404
    w1 w2 w3 w4 w5 w6 w7)
SLOW_A=(busy 500 529)
SLOW_B=(refused nodns settings-stall)
SLOW_C=(after-500 after-drop)
if [ $# -gt 0 ]; then ROWS=("$@"); else ROWS=("${FAST[@]}" "${SLOW_A[@]}" "${SLOW_B[@]}" "${SLOW_C[@]}"); fi

in_container() { # in_container <evidence folder> <command…>: as root, no network, the binary at /cc/claude
    local out=$1
    shift
    docker run --rm --network none \
        -v "$CLAUDE:/cc/claude:ro" -v "$HERE:/probe:ro" -v "$out:/evidence" \
        "$IMAGE" bash -c "$*; chown -R $(id -u):$(id -g) /evidence"
}

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/v"
in_container "$WORK/v" '/cc/claude --version > /evidence/version.txt 2>&1'
VERSION=$(sed -n 's/^\([0-9][0-9.]*[0-9]\) (Claude Code)$/\1/p' "$WORK/v/version.txt")
if [ -z "$VERSION" ]; then
    echo "the binary did not print a Claude Code version: $(head -c 200 "$WORK/v/version.txt")" >&2
    exit 1
fi
OUT=$HERE/evidence/$VERSION
mkdir -p "$OUT"
echo "== claude $VERSION ($CLAUDE); evidence in $OUT"
echo "== image: $(docker image inspect --format '{{.Id}}' "$IMAGE")"

# The rows, in parallel groups: the outages take about three minutes each.
pick() { local r w; for r in "$@"; do for w in "${ROWS[@]}"; do [ "$r" = "$w" ] && printf '%s ' "$r"; done; done; }
pids=()
for group in "$(pick "${FAST[@]}")" "$(pick "${SLOW_A[@]}")" "$(pick "${SLOW_B[@]}")" "$(pick "${SLOW_C[@]}")"; do
    [ -n "${group// /}" ] || continue
    for r in $group; do rm -rf "${OUT:?}/$r"; done
    first=${group%% *}
    in_container "$OUT" "bash /probe/rows.sh $group" >"$WORK/group-$first.txt" 2>&1 &
    pids+=($!)
done
for p in "${pids[@]}"; do wait "$p" || true; done
cat "$WORK"/group-*.txt
cp "$WORK/v/version.txt" "$OUT/version.txt"

# Nothing about this machine or a person is kept: the attribution text Claude Code puts in its own
# instructions, the host's kernel and name, the running user's name and home. A file holding one
# is removed and the run fails (the stand-in saves only what each row checks, so none should).
LEAKED=0
for p in "Co-Authored-By" "Generated with [Claude Code]" "$(uname -r)" "$(hostname)" "$HOME" "$(id -un)"; do
    [ -n "$p" ] || continue
    while IFS= read -r f; do
        [ -n "$f" ] || continue
        echo "FAIL  evidence: ${f#"$OUT"/} held something of this machine or a person: removed" >&2
        rm -f "$f"
        LEAKED=1
    done < <(grep -rlF -- "$p" "$OUT" || true)
done

# factoryctl's reading of a log: a throwaway program over the library, as tests/container builds
# its own.
echo "== building factoryctl's reader"
mkdir -p "$WORK/reader/src"
cat >"$WORK/reader/Cargo.toml" <<EOF
[package]
name = "session-stop"
version = "0.0.0"
edition = "2024"
publish = false

[dependencies]
factoryctl = { path = "$REPO" }

[workspace]
EOF
cat >"$WORK/reader/src/main.rs" <<'EOF'
use factoryctl::service::wrapper::{claude_logged_in, organisation_policy_after};
use factoryctl::session::{SessionReply, session_end};
use std::path::Path;

// <code> <log>: session_end's reading; `auth <code> <stdout>`: doctor's `claude login` row;
// `org <code> <home> <start ms> <end ms>`: its `organisation policy` row, after `claude doctor`.
fn main() {
    let a: Vec<String> = std::env::args().collect();
    match a[1].as_str() {
        "auth" => {
            let code: i32 = a[2].parse().expect("an exit code");
            let out = std::fs::read(&a[3]).expect("the output");
            let pass = claude_logged_in(code, &out);
            println!("claude login: {}", if pass { "pass" } else { "fail" });
        }
        "org" => {
            let code: i32 = a[2].parse().expect("an exit code");
            let before: u128 = a[4].parse().expect("a time");
            let now: u128 = a[5].parse().expect("a time");
            match organisation_policy_after(code, Path::new(&a[3]), before, now, "<creds>") {
                Ok(()) => println!("organisation policy: pass"),
                Err((why, _)) => println!("organisation policy: {why:?}"),
            }
        }
        _ => {
            let code: i32 = a[1].parse().expect("an exit code");
            let end = session_end(&SessionReply::Exited(code), Path::new(&a[2]));
            println!("stop={:?} worked={}", end.stop, end.worked);
        }
    }
}
EOF
CARGO_TARGET_DIR="$REPO/target/claude-api" \
    cargo build --quiet --manifest-path "$WORK/reader/Cargo.toml"
READER=$REPO/target/claude-api/debug/session-stop

FAILS=0
PASSES=0
meta() { sed -n "s/^$2: //p" "$OUT/$1/meta"; }
seconds_within() { awk -v s="$1" -v lo="$2" -v hi="$3" 'BEGIN { exit !(s >= lo && s <= hi) }'; }
count() { grep -c "$2" "$OUT/$1/stdout.jsonl" || true; }
# row <row> <what it is> <answer pattern | -> <check…>: the answer is session_end's on the
# session's log as the driver keeps it (the root step's line, stdout, stderr)
row() {
    local r=$1 what=$2 want=$3
    shift 3
    if [ ! -f "$OUT/$r/meta" ]; then
        FAILS=$((FAILS + 1))
        echo "FAIL  $r ($what): no answer was saved"
        return
    fi
    local answer=-
    if [ "$want" != - ]; then
        { echo "factoryctl: ready"; cat "$OUT/$r/stdout.jsonl" "$OUT/$r/stderr.txt"; } >"$WORK/$r.log"
        answer=$("$READER" "$(meta "$r" exit)" "$WORK/$r.log")
        echo "$answer" >"$OUT/$r/answer"
    fi
    local ok=1
    if [ "$want" != - ] && ! printf '%s\n' "$answer" | grep -qE "^$want\$"; then ok=0; fi
    if [ $# -gt 0 ] && ! "$@"; then ok=0; fi
    if [ $ok = 1 ]; then
        PASSES=$((PASSES + 1))
        echo "PASS  $r ($what): exit $(meta "$r" exit), $(meta "$r" seconds) s; $answer"
    else
        FAILS=$((FAILS + 1))
        echo "FAIL  $r ($what): exit $(meta "$r" exit), $(meta "$r" seconds) s; $answer; want $want"
    fi
    # The raw answer's lines that decide, each once.
    python3 -I "$HERE/show.py" "$OUT/$r/stdout.jsonl" | sed 's/^/      | /'
}
exit_is() { [ "$(meta "$1" exit)" = "$2" ]; }
quick() { exit_is "$1" 1 && seconds_within "$(meta "$1" seconds)" 0 10; }
quick_ok() { exit_is "$1" 0 && seconds_within "$(meta "$1" seconds)" 0 10; }
outage() { exit_is "$1" 1 && seconds_within "$(meta "$1" seconds)" 120 300 && [ "$(count "$1" '"subtype":"api_retry"')" = 10 ]; }
none_left() { [ "$(meta "$1" 'claude processes left')" = 0 ]; }
retrying() { exit_is "$1" 124 && [ "$(count "$1" '"subtype":"api_retry"')" -ge 2 ] && none_left "$1"; }
logged_out() { exit_is "$1" 1 && grep -q '"loggedIn": *false' "$OUT/$1/stdout.jsonl" && grep -q '"authMethod": *"none"' "$OUT/$1/stdout.jsonl"; }
logged_in() { grep -q '"loggedIn": *true' "$OUT/$1/stdout.jsonl" && grep -q '"authMethod": *"oauth_token"' "$OUT/$1/stdout.jsonl"; }
# stdin_sent <row>: the first request's user message holds the prompt, a newline, then the stdin
# whole and unchanged; and the stdin's text is not in the stream-json output
stdin_sent() {
    python3 -I - "$OUT/$1" <<'PY2'
import sys
d = sys.argv[1]
stdin = open(d + '/stdin.txt', encoding='utf-8').read()
block = open(d + '/stdin-block.txt', encoding='utf-8').read()
marker = stdin[stdin.index('MARKER'):][:20]
out = open(d + '/stdout.jsonl', encoding='utf-8', errors='replace').read()
sys.exit(0 if block == 'say hello\n' + stdin and marker not in out else 1)
PY2
}
# settings_refused <row>: Claude Code would not start without the organisation's settings: exit
# 1, no request for a model, nothing on stdout (no stream-json at all), and its sentence at the
# start of a line on stderr (factoryctl::session::SETTINGS_NOT_LOADED)
settings_refused() {
    exit_is "$1" 1 && ! grep -q '/v1/messages' "$OUT/$1/requests.log" && [ ! -s "$OUT/$1/stdout.jsonl" ] &&
        grep -q '^Your organization requires remote managed settings to load, but they could not be loaded\.' \
            "$OUT/$1/stderr.txt"
}
# doctor_row <row> <want>: doctor's own reading of the saved call (the `claude login` row for an
# `auth` row, the `organisation policy` row for an `org` row), exactly <want>; saved as `answer`
doctor_row() {
    local got
    if [ "$(sed -n 's/^mode: \([a-z]*\),.*/\1/p' "$OUT/$1/meta")" = auth ]; then
        got=$("$READER" auth "$(meta "$1" exit)" "$OUT/$1/stdout.jsonl")
    else
        got=$("$READER" org "$(meta "$1" exit)" "$OUT/$1/home" "$(meta "$1" start-ms)" "$(meta "$1" end-ms)")
    fi
    echo "$got" >"$OUT/$1/answer"
    echo "      | $got"
    [ "$got" = "$2" ]
}
# doctor_order_ok <row>: in each of the twelve runs, neither file was there before `claude
# doctor`, `organisation policy` passes (organisation_policy_after) and so does `claude login`
# (claude_logged_in) on `auth status` run after it; the counts saved as `answer`
doctor_order_ok() {
    local n m policy login org=0 auth=0 clean=0
    for n in $(seq 1 12); do
        m=$OUT/$1/$n/meta
        [ "$(sed -n 's/^files before: //p' "$m")" = 0 ] && clean=$((clean + 1))
        policy=$("$READER" org "$(sed -n 's/^doctor exit: //p' "$m")" "$OUT/$1/$n/home" \
            "$(sed -n 's/^start-ms: //p' "$m")" "$(sed -n 's/^end-ms: //p' "$m")")
        [ "$policy" = 'organisation policy: pass' ] && org=$((org + 1))
        login=$("$READER" auth "$(sed -n 's/^auth exit: //p' "$m")" "$OUT/$1/$n/auth.json")
        [ "$login" = 'claude login: pass' ] && auth=$((auth + 1))
    done
    printf 'clean before: %s of 12; organisation policy pass: %s of 12; claude login pass: %s of 12\n' \
        "$clean" "$org" "$auth" | tee "$OUT/$1/answer" | sed 's/^/      | /'
    [ "$clean" = 12 ] && [ "$org" = 12 ] && [ "$auth" = 12 ]
}
no_token_anywhere() { ! grep -rqF -e sk-ant-oat01-fake-token-for-the-stand-in "$OUT"; }

L='UsageLimit \{ resets_at: Some\([0-9]+\), kind: "seven_day" \}'
echo "== the endings (the first table)"
for r in "${ROWS[@]}"; do
    case $r in
    ok) row ok "the control: the service answers" 'stop=Finished worked=true' quick_ok ok ;;
    weekly) row weekly "a weekly limit, 429 with the plan's headers" "stop=$L worked=false" quick weekly ;;
    fivehour) row fivehour "a five-hour limit" 'stop=UsageLimit \{ resets_at: Some\([0-9]+\), kind: "five_hour" \} worked=false' quick fivehour ;;
    weekly-extra-off) row weekly-extra-off "a weekly limit, extra usage not set up" "stop=$L worked=false" quick weekly-extra-off ;;
    spend) row spend "a spend limit with a weekly limit behind it (as a weekly limit)" "stop=$L worked=false" quick spend ;;
    spend-alone) row spend-alone "made up: extra usage refused, no plan limit behind it" 'stop=Service worked=false' quick spend-alone ;;
    busy) row busy "servers busy: 429 without the plan's headers" 'stop=Service worked=false' outage busy ;;
    500) row 500 "500" 'stop=Service worked=false' outage 500 ;;
    529) row 529 "529" 'stop=Service worked=false' outage 529 ;;
    refused) row refused "connection refused" 'stop=Service worked=false' outage refused ;;
    nodns) row nodns "no DNS" 'stop=Service worked=false' outage nodns ;;
    401) row 401 "401" 'stop=Account \{ error: AuthenticationFailed \} worked=false' quick 401 ;;
    revoked) row revoked "a revoked token (403)" 'stop=Account \{ error: AuthenticationFailed \} worked=false' quick revoked ;;
    notoken) row notoken "no token" 'stop=Account \{ error: AuthenticationFailed \} worked=false' quick notoken ;;
    orgoff) row orgoff "the organisation does not allow subscriptions (403)" 'stop=Account \{ error: OauthOrgNotAllowed \} worked=false' quick orgoff ;;
    hold) row hold "made up: an account on hold (403); 2.1.330 names it authentication_failed" 'stop=Account \{ error: AuthenticationFailed \} worked=false' quick hold ;;
    credit) row credit "no credit (400)" 'stop=Account \{ error: BillingError \} worked=false' quick credit ;;
    model) row model "the model is not available (404)" 'stop=Account \{ error: ModelNotFound \} worked=false' quick model ;;
    after-ok) row after-ok "a turn of work, then the answer" 'stop=Finished worked=true' quick_ok after-ok ;;
    after-weekly) row after-weekly "a turn of work, then a weekly limit" "stop=$L worked=true" quick after-weekly ;;
    after-401) row after-401 "a turn of work, then a 401" 'stop=Account \{ error: AuthenticationFailed \} worked=true' quick after-401 ;;
    after-500) row after-500 "a turn of work, then an outage (500)" 'stop=Service worked=true' outage after-500 ;;
    after-drop) row after-drop "a turn of work, then lost connections" 'stop=Service worked=true' outage after-drop ;;
    after-credit) row after-credit "a turn of work, then a credit refusal" 'stop=Account \{ error: BillingError \} worked=true' quick after-credit ;;
    auth-status-ok) row auth-status-ok "auth status, the service up" - logged_in auth-status-ok ;;
    auth-status-nonet) row auth-status-nonet "auth status, no network: still logged in (no request needed)" - logged_in auth-status-nonet ;;
    auth-status-notoken) row auth-status-notoken "auth status, no token: not logged in, exit 1" - logged_out auth-status-notoken ;;
    settings-ok) row settings-ok "the organisation's settings required (Task 13), their fetch answered 404: the control" 'stop=Finished worked=true' quick_ok settings-ok ;;
    settings-500) row settings-500 "the same, their fetch answered 500: an outage" 'stop=Service worked=false' settings_refused settings-500 ;;
    settings-stall) row settings-stall "the same, their fetch never answered: an outage" 'stop=Service worked=false' settings_refused settings-stall ;;
    settings-401) row settings-401 "the same, the token refused (401) at their fetch: the same ending, so an outage too" 'stop=Service worked=false' settings_refused settings-401 ;;
    settings-notoken) row settings-notoken "the same, no token: no fetch, the usual ending" 'stop=Account \{ error: AuthenticationFailed \} worked=false' quick settings-notoken ;;
    doctor-auth-404) row doctor-auth-404 "doctor's claude auth status, the key, settings 404 (Task 13): logged in" - doctor_row doctor-auth-404 'claude login: pass' ;;
    doctor-auth-500) row doctor-auth-500 "the same, settings 500: auth status needs no settings, still logged in" - doctor_row doctor-auth-500 'claude login: pass' ;;
    doctor-org-nokey) row doctor-org-nokey "doctor's claude doctor without the key (the control), settings 404: {} and a fresh time" - doctor_row doctor-org-nokey 'organisation policy: pass' ;;
    doctor-org-404) row doctor-org-404 "the same with the key: still {} and a fresh time" - doctor_row doctor-org-404 'organisation policy: pass' ;;
    doctor-order-nokey) row doctor-order-nokey "doctor's order (fix round 2): claude doctor, then auth status, 12 runs, no key: every row passes" - doctor_order_ok doctor-order-nokey ;;
    doctor-order-404) row doctor-order-404 "the same with the key, settings 404" - doctor_order_ok doctor-order-404 ;;
    doctor-org-500) row doctor-org-500 "the same with the key, settings 500: exit 1, nothing written, never a pass" - doctor_row doctor-org-500 'organisation policy: Unclear' ;;
    stdin-small) row stdin-small "a file on stdin (Task 16): sent after the prompt and a newline, whole; not in the output" 'stop=Finished worked=true' stdin_sent stdin-small ;;
    stdin-large) row stdin-large "a 131072-byte file on stdin, the same" 'stop=Finished worked=true' stdin_sent stdin-large ;;
    esac
done
echo "== Claude Code's own wait, CLAUDE_CODE_RETRY_WATCHDOG=1 (the second table)"
for r in "${ROWS[@]}"; do
    case $r in
    w1) row w1 "a weekly limit, reset 30 s away: waited, and went on in the same session" 'stop=Finished worked=true' \
        sh -c '[ "$1" = 0 ] && [ "$2" = 1 ]' _ "$(meta w1 exit)" "$(count w1 '"subtype":"api_retry"')" ;;
    w2) row w2 "the same, with extra usage refused (a spend limit): stopped at once" "stop=$L worked=false" quick w2 ;;
    w3) row w3 "the reset a day away, MAX_USAGE_LIMIT_WAIT_MS=10000: stopped at once" "stop=$L worked=false" quick w3 ;;
    w4) row w4 "the reset a day away, ended by SIGTERM after 25 s: nothing left running" - sh -c '[ "$1" = 124 ] && [ "$2" = 0 ]' _ "$(meta w4 exit)" "$(meta w4 'claude processes left')" ;;
    w5) row w5 "servers busy: still retrying when ended after 25 s" - retrying w5 ;;
    w6) row w6 "401: stopped as without the setting" 'stop=Account \{ error: AuthenticationFailed \} worked=false' quick w6 ;;
    w7) row w7 "500: still retrying when ended after 40 s" - retrying w7 ;;
    esac
done
if no_token_anywhere; then
    PASSES=$((PASSES + 1))
    echo "PASS  the fake token is in no saved answer"
else
    FAILS=$((FAILS + 1))
    echo "FAIL  the fake token is in a saved answer"
fi
if [ "$LEAKED" = 0 ]; then
    PASSES=$((PASSES + 1))
    echo "PASS  the evidence holds nothing of this machine or a person"
else
    FAILS=$((FAILS + 1))
    echo "FAIL  the evidence held something of this machine or a person (removed, see above)"
fi
echo "== claude $VERSION: $PASSES passed, $FAILS failed"
[ "$FAILS" = 0 ]
