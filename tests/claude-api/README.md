# Claude Code's real endings, against a stand-in

How a real `claude -p` session ends when the service refuses it: on a usage limit, an outage, a
sign-in failure. factoryctl reads why a session ended from Claude Code's own stream-json events
(`factoryctl::session::session_stop`, docs/04 "Why a session ended"), and decides from it whether
the session is counted, how long to wait and when to stop for the owner (docs/03, point 4). This
test runs a given `claude` binary against a local stand-in for `api.anthropic.com` and checks each
ending against that reading, so a change in Claude Code shows as a failed row.

**Run it before a Claude Code version is added to the tested list** (docs/07, "Claude Code"). It
is not part of `cargo test`.

```sh
tests/claude-api/run.sh <path of a claude binary> [row …]
```

- It takes the path of a native `claude` binary (an ELF file, such as the one in the
  `claude-code` package) and **never downloads one**, nor anything else.
- It runs in the image `tests/container/run.sh` builds (`factoryctl-session-test`, Ubuntu 26.04
  with `python3`, `openssl` and `socat`): run that once first.
- Every container has **no network** (`--network none`). The stand-in listens on `127.0.0.1:443`
  with a self-signed certificate for `api.anthropic.com` (an `/etc/hosts` line and
  `NODE_EXTRA_CA_CERTS`), and the session has a **fake token only**,
  `sk-ant-oat01-fake-token-for-the-stand-in`. Never give it a real token: no row needs one, and a
  saved answer is checked not to hold the fake one.
- The sessions run as an unprivileged user, `probe`, with `-p --dangerously-skip-permissions
  --setting-sources user --output-format stream-json --verbose`, as factoryctl's sessions do.
- With no rows named, it runs all of them, in four containers at once; the outages take about
  three minutes each (Claude Code's own ten retries), so a whole run takes about eight minutes.

Each row's raw answer is saved under `evidence/<version>/<row>/`: `stdout.jsonl` (the stream-json
output), `stderr.txt`, `requests.log` (what the stand-in was asked: time, path, the model, whether
a token came, never the token), `meta` (the exit code, the seconds, the `claude` processes left)
and `answer` (`session_end`'s reading of the session's log as the driver keeps it); for the stdin
rows also `stdin.txt` and `stdin-block.txt` (only the one text block of the request that holds the
stdin, with its SHA-256 and length in `stdin-block.sha256`). Nothing else of a request is saved:
Claude Code's own instructions describe the machine it runs on. They hold no account's details
(there is no account behind the fake token), and `run.sh` removes any saved file holding the
attribution text Claude Code puts in its instructions, the host's kernel version or name, or the
running user's name or home, and fails the run.

## The files

| File | What it is |
|---|---|
| `run.sh` | the runner: the containers, then the checks, `PASS` or `FAIL` per row |
| `rows.sh` | inside a container: the stand-in started, and each row's session |
| `server.py` | the stand-in for `api.anthropic.com`: answers `/v1/messages` as `/tmp/mode` says, and the organisation's settings as `/tmp/settings-mode` says (404 when absent) |
| `show.py` | prints the lines of a saved answer that decide (for reading the evidence) |
| `evidence/` | the saved answers, by Claude Code version |

Started from the 2026-12-01 probe (Claude Code 2.1.333), whose evidence was mostly not saved. The
stand-in's replies are made up, apart from the shape of a real plan limit (the
`anthropic-ratelimit-unified-*` headers), which two M39 logs showed. The rows marked **made up**
have no known real reply: what Claude Code says to them is recorded, and only its error name is
tested in `tests/session.rs`.

## The rows

The first table: how each session ends, with Claude Code's default retries.

| Row | The stand-in answers | Wanted (`session_end`) |
|---|---|---|
| `ok` | the answer | `Finished` |
| `weekly`, `fivehour` | 429 with the plan's headers, `seven_day` or `five_hour`, a reset a day away | `UsageLimit`, the reset and the kind |
| `weekly-extra-off` | the same, extra usage not set up (`overage_not_provisioned`) | `UsageLimit` |
| `spend` | a spend limit with a weekly limit behind it (`org_level_disabled_until`) | `UsageLimit`, as a weekly limit |
| `spend-alone` | **made up**: extra usage refused, no plan limit behind it (no claim, no reset) | `Service` (no `rateLimitType`) |
| `busy` | 429 without the plan's headers ("not your usage limit") | `Service` |
| `500`, `529` | 500; 529 | `Service` |
| `refused`, `nodns` | no service on the port; no address for the name | `Service` |
| `401`, `revoked`, `notoken` | 401; 403 "token revoked"; no token at all | `Account`, `authentication_failed` |
| `orgoff` | 403, subscriptions not allowed for the organisation | `Account`, `oauth_org_not_allowed` |
| `hold` | **made up**: 403 "account is on hold" | `Account`, `authentication_failed` (2.1.330's name for it) |
| `credit` | 400, credit too low | `Account`, `billing_error` |
| `model` | 404 for the model | `Account`, `model_not_found` |
| `after-…` | a turn of work (one Bash call), then the answer, a weekly limit, a 401, a 500, lost connections, a credit refusal | as above, with `worked` |
| `auth-status-ok`, `auth-status-nonet` | `claude auth status`, the service up; no network at all | logged in (`oauth_token`) both times, exit 0 |
| `auth-status-notoken` | `claude auth status` with no token | not logged in (`none`), exit 1 |
| `settings-ok` | the managed settings require the organisation's settings to load (`forceRemoteSettingsRefresh`, Task 13); their fetch answered 404 (none) | `Finished` |
| `settings-500`, `settings-stall` | the same; the fetch answered 500; it never answered | `Service`: exit 1, no request for a model, nothing on stdout, and the one stderr line starting `Your organization requires remote managed settings to load, but they could not be loaded.` |
| `settings-401` | the same; the fetch answered 401 (the token refused) | `Service`, the same ending (so a refused token is read as an outage here) |
| `settings-notoken` | the same, with no token: no fetch | `Account`, `authentication_failed`, as `notoken` |
| `doctor-auth-404`, `doctor-auth-500` | the build user's `doctor`'s `claude auth status` (as `src/service/wrapper.rs` runs it), with the key; settings 404, 500 | `claude login` passes both times (`claude_logged_in`) |
| `doctor-org-nokey`, `doctor-org-404`, `doctor-org-500` | its `claude doctor` in an empty home: without the key (the control), with it; settings 404, 500 | `organisation policy` (`organisation_policy_after` on the files written): passes, passes, `Unclear` |
| `doctor-order-nokey`, `doctor-order-404` | the doctor's order since fix round 2: `claude doctor`, then `claude auth status`, in one emptied home, twelve times; without the key, with it (settings 404) | in all 12: neither file there before `claude doctor`; `organisation policy` and `claude login` pass |
| `stdin-small`, `stdin-large` | the answer; the session has a file on its stdin, as factoryctl hands it the owner's rulings (Task 16): a short JSON body with escaped quotes, a `\n` and non-ASCII; one of 131072 bytes | `Finished`; a text block of the first request's user message is exactly the prompt, a newline, then the file; the file's text is not in the output |

The second table: Claude Code's own wait, `CLAUDE_CODE_RETRY_WATCHDOG=1` (factoryctl does not set
it; docs/06).

| Row | Test | Wanted |
|---|---|---|
| `w1` | a weekly limit, reset 30 s away | it waits, and goes on in the same session (exit 0, one `api_retry`) |
| `w2` | the same, extra usage refused (a spend limit) | it stops at once, as without the setting |
| `w3` | the reset a day away, `CLAUDE_CODE_RETRY_WATCHDOG_MAX_USAGE_LIMIT_WAIT_MS=10000` | it stops at once |
| `w4` | the reset a day away, `SIGTERM` after 25 s | it ends, and no `claude` is left running |
| `w5`, `w7` | servers busy; 500 | still retrying when ended after 25 s; 40 s |
| `w6` | 401 | it stops, as without the setting |

## Runs

| Date | Claude Code | Result |
|---|---|---|
| 2026-12-03 | 2.1.330 (`claude-code_2.1.330-1`) | every row passed; see `evidence/2.1.330/` |
| 2026-12-03 | 2.1.330, with Task 13's `settings-…` rows added | 43 of 43 passed; only the new rows' evidence was kept (the others' differed in times and ids only) |
| 2026-12-03 | 2.1.330, with the `doctor-…` rows added (fix round 1) | 48 of 48 passed; only the new rows' evidence was kept |
| 2026-12-03 | 2.1.330, with the `doctor-order-…` rows added (fix round 2) | 50 of 50 passed; only the new rows' evidence was kept |

The server's version, 2.1.311, was not run: its package would have to be downloaded, which needs
the owner's yes.
