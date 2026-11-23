# factoryctl plan 3a: the driver and the commands — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The driver (`factoryctl run`) and every build command a person uses (`log`, `watch`, `events`, `stop`, `accept config`, `grant sessions`, `list`, `status`, `rulings`, `version`), with the standard options, working against plan 2's GitHub library and a session service reached over its socket, which this plan only talks to (3b builds it).

**Architecture:** The driver is a loop over areas that decides each step from facts it reads itself (GitHub through `Gh`, the checkout through the tamper check, its own state files) and acts through narrow traits (`SessionStarter`, `Notifier`, `ProcessProbe`, `Clock`), so every rule is table-tested with fakes on the laptop. Everything the driver does is one JSON event appended to `<state>/<build>/driver.log`; `log`, `events`, `status` and notifications are views of that file. Commands are thin `clap` wrappers over library functions.

**Tech Stack:** Rust 1.100 (edition 2024; `rust-version` 1.99); existing `clap` 4 (derive), `serde`, `serde_json`, `toml`, `thiserror`, `time`, `nix` (add the `fcntl` feature for the lock), `tempfile` (tests). No new crates unless a task names one. Notifications go through `curl` as a child process (as GitHub goes through `gh`).

**Spec:** `docs/03-build-model.md` (one area, start to finish); `docs/04-commands.md` (every command, the standard options, exit codes, `run`'s checks, `events`, `factoryctl session`); `docs/05-configuration.md` (the files, `[sessions]`, `[tamper]`, `[notify]`, `[paths]`, validation); `docs/06-safety.md` layers 1, 3, 6; `TODO/2026-11-23-plan-2-carried.md` (items tagged 3a); `reference/m39/run-areas.sh` (the parity baseline).

**This is plan 3a of 6.** Plans 1 and 2 are merged. Then: 3b the session service and its root step; 4 `init`, `doctor`, `setup`, `info`; 5 the `.deb` and the apt repository.

## Global Constraints

- **The driver never merges, stops or moves on by doubt.** A GitHub error, an unreadable state file or an answer it cannot parse stops for the owner (exit 3) or refuses to start (exit 5); it never counts as "built", "no stop" or "passed".
- **Exit codes:** 0 built or stopped on the stop file; 3 needs the owner; 4 an area out of sessions; 5 setup wrong; 1 a command that did not succeed (`doctor`, an unexpected error); 2 a usage error (`clap`). The driver never uses 1 or 2.
- **State is the driver user's**, under `[paths] state`: `<state>/<build>/driver.log` (JSON lines), `<state>/<build>/logs/area-<area>-<UTC timestamp>.jsonl`, `<state>/<build>/stop`, `<state>/<build>/sessions.toml`, `<state>/<build>/driver.json`, `<state>/<build>/accept-config`. Every write is atomic (temporary file in the same folder, then rename), except appends to `driver.log` and session logs.
- **The lock** is `/run/user/<driver uid>/factoryctl/<build>.lock`, an advisory exclusive `flock`, held for the driver's whole run; no path comes from an environment variable.
- **The event stream:** one JSON object per line, `format: 1`, fields exactly as `docs/04` "The events and their fields"; `time` RFC 3339 UTC; `run` the run's start time.
- **The session socket** is `/run/factoryctl/session-<build>.sock`; the request and reply are exactly as Task 6 writes into `docs/04`.
- **Sentence form:** modes are words (`run foreground`, `stop area`), no default mode (the command alone prints its modes, exit 2), the build after the mode, value options as long flags; `-h` and `-V` are the only short flags; `--json` on `status`, `list`, `version`; `--color auto|always|never` and `NO_COLOR`.
- No `unwrap`/`expect` on anything from outside the process (files, GitHub, the socket, the environment).
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` (and with `--features panic-test`), `cargo test`, `cargo test --features panic-test` pass before every commit.
- Commits: small, by concern, subject `Area: what it does` (`Config: …`, `State: …`, `Driver: …`, `Commands: …`), signed, **no AI attribution**. Tests never touch the network, run `gh`, `curl`, `systemctl` or `claude`.

## Review Focus

1. **The driver dies or the laptop reboots mid-session** → the next `run` resumes: the session count already includes the interrupted session, the lock is free (an `flock` dies with its process), and no stop file is left behind (Task 4 `lock_freed_when_dropped`; Task 8 `resume_counts_interrupted_session`).
2. **A session prints a fake control line** (`factoryctl: exit 0` in the middle of its output, or after a real exit line) → only the final line before the connection closes counts; earlier ones are logged as output (Task 6 `exit_line_only_when_last`).
3. **`stop area` while the current area is still unfinished** → the area keeps getting sessions until its gate merges it or it blocks, then the driver stops with exit 0 and removes the stop file (Task 8 `area_stop_waits_for_merge`).
4. **Two `run`s of the same build at once** (one background, one foreground) → the second refuses with exit 5 naming the lock, and changes nothing (Task 9 `second_run_refused`).
5. **A corrupt or hand-edited `sessions.toml`** → the driver refuses to start (exit 5, naming the file) rather than treating the counts as zero (Task 4 `corrupt_counts_refused`).

---

## File Structure

```text
src/
├── config/             # (modify) format = 1, [tamper], [notify] silent_hours, name and path checks
├── tamper/             # (modify) folder_links = "inside-checkout"; accepted links reported
├── github/writes.rs    # labels, the integration branch, marking an area built, the token's login
├── state/
│   ├── mod.rs          # StatePaths for a build; atomic writes
│   ├── stop.rs         # the stop file
│   ├── counts.rs       # sessions.toml: used and granted sessions per area
│   ├── lock.rs         # the run lock
│   └── status.rs       # driver.json: what the driver is doing now
├── events.rs           # the Event type, the driver.log writer and reader, text rendering
├── notify.rs           # Notifier (ntfy through curl), which events notify, the silence watch
├── session.rs          # SessionStarter, the socket client, the reply protocol, session-end reasons
├── driver/
│   ├── mod.rs          # Driver (its dependencies), run_driver: the loop
│   ├── area.rs         # one pass over one area: what to do next
│   └── preflight.rs    # the checks before the loop (exit 5)
├── commands/           # one file per command group, called from main
│   ├── mod.rs          # shared: loading the build, --color, exit codes
│   ├── run.rs  log.rs  watch.rs  stop.rs  grant.rs  accept.rs  list.rs  status.rs  rulings.rs  version.rs
└── cli.rs              # (modify) every command in the sentence form
packaging/systemd/factoryctl-driver@.service   # the driver's user service (run background)
tests/
├── config.rs (add)  tamper.rs (add)  github_writes.rs  state.rs  events.rs  notify.rs
├── session.rs  driver_area.rs  driver_loop.rs  preflight.rs  commands.rs
```

---

### Task 1: Config: format, `[tamper]`, `silent_hours`, names and paths

**Files:**
- Modify: `src/config/raw.rs`, `src/config/mod.rs`, `src/config/validate.rs`, `tests/fixtures/m39.toml`
- Test: `tests/config.rs` (add rows)

**Interfaces:**
- Produces:
  - `BuildConfig` gains `pub tamper: TamperSettings` and `Notify::Ntfy` gains `silent_hours: u32`.
  - `pub struct TamperSettings { pub folder_links: FolderLinks, pub submodules: Submodules }`, `pub enum FolderLinks { InsideCheckout, Refuse }`, `pub enum Submodules { Refuse }` (TOML values `"inside-checkout"`, `"refuse"`).
  - A top-level `format` key, required, must be `1`.

- [ ] **Step 1: Write the failing tests** — add to `invalid_configs` (each must fail, message naming the key): `format` missing; `format = 2`; `[tamper]` missing; `folder_links = "sometimes"`; `submodules = "compare"`; `method = "ntfy"` without `silent_hours`; `silent_hours = 0`; `areas.ids = []`; worktrees inside checkout (`checkout = "~/x"`, `worktrees = "~/x/wt"`); checkout inside worktrees. Add `load_build_refuses_bad_names`: names `""`, `"a/b"`, `".."`, `".hidden"`, `"a b"` → `ConfigError` before any file is read (no file exists for them). Update the fixture with `format = 1`, `[tamper] folder_links = "refuse"`, `submodules = "refuse"`, `silent_hours = 6`; `valid_fixture_loads` asserts the new fields.
- [ ] **Step 2: Run** `cargo test --test config` — Expected: FAIL (unknown fields / missing checks).
- [ ] **Step 3: Implement.** Build names: `[A-Za-z0-9][A-Za-z0-9._-]*`, checked in `load_build` before the path is built. Path containment compares the resolved absolute paths component-wise (`Path::starts_with`), both ways.
- [ ] **Step 4: Run** `cargo test` — Expected: PASS (fix every other test whose config string lacks the new keys).
- [ ] **Step 5: Commit** — `git commit -m "Config: format 1, [tamper], silent_hours, and refused names and nested paths"`.

---

### Task 2: Tamper: links to folders inside the checkout

**Files:**
- Modify: `src/tamper/disk.rs`, `src/tamper/mod.rs`
- Test: `tests/tamper.rs` (add)

**Interfaces:**
- Consumes: `FolderLinks` (Task 1).
- Produces: `tamper_check(gh, repo, branch, root, protected, folder_links: FolderLinks) -> Result<Vec<String>, Vec<String>>` — `Ok` carries the folder links it accepted (repo paths), for the log.

Rule (`docs/06` layer 6, "Symbolic links"): with `InsideCheckout`, an unknown link whose target is a **directory** passes only when (a) its canonical target is inside the canonical root and in no `.git`, (b) its own path is not matched by `Protected`, and (c) no root-anchored protected pattern (a pattern without a leading `**/`) has a body that starts with `<link path>/`. Everything else about links is unchanged. With `Refuse`, directory links fail as today.

- [ ] **Step 1: Write the failing tests:** `folder_link_inside_passes` (`.venv/lib64 -> lib`, returned in the `Ok` list); `folder_link_refused_when_refuse`; `folder_link_outside_fails`; `folder_link_into_git_fails`; `folder_link_at_protected_path_fails` (`.claude -> docs`); `folder_link_over_anchored_pattern_fails` (a link `.github2` is fine, but a link `x` with `extra = ["x/secret.md"]` fails); `folder_link_to_protected_target_still_compared` (`l -> sub`, `sub/CLAUDE.md` not on GitHub → fails as today, through `sub`).
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement.** **Step 4: Run** — PASS; fix the existing callers' signature.
- [ ] **Step 5: Commit** — `git commit -m "Tamper: links to folders inside the checkout, when the build allows them"`.

---

### Task 3: GitHub writes

**Files:**
- Create: `src/github/writes.rs` (`pub mod writes;` in `src/github/mod.rs`)
- Test: `tests/github_writes.rs`

**Interfaces:**
- Consumes: `Gh`, `GhError`, `enc` (plan 2).
- Produces:
  - `ensure_labels(gh, cfg) -> Result<Vec<String>, GhError>` — `GET repos/<repo>/labels` (all pages); `POST repos/<repo>/labels` with `name` (and `color` `ededed`) for each of `cfg.labels` missing; returns the names created.
  - `ensure_integration_branch(gh, cfg) -> Result<bool, GhError>` — `GET repos/<repo>/git/ref/heads/<integration>`; on 404 only, `GET repos/<repo>/git/ref/heads/<base>` and `POST repos/<repo>/git/refs` with `ref=refs/heads/<integration>` and `sha=<base sha>`; `true` when created. Any other error is an error.
  - `mark_built(gh, cfg, issue: u64, pr: u64, merge_sha: &str) -> Result<(), GhError>` — `POST repos/<repo>/issues/<issue>/labels` with `labels[]=<built>`, then `POST repos/<repo>/issues/<issue>/comments` with body `Built: PR #<pr> merged at <merge_sha>.`
  - `token_login(gh) -> Result<String, GhError>` — `GET user`, `login`.

- [ ] **Step 1: Write the failing tests** with `FakeGh`: `creates_missing_labels_only`; `labels_error_propagates`; `branch_exists_untouched` (no POST); `branch_created_from_base`; `branch_lookup_error_is_not_404` (a 502 → Err, no POST); `mark_built_labels_then_comments` (exact fields and body); `login_read`.
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement.** **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** — `git commit -m "GitHub: labels, the integration branch, marking an area built, the token's login"`.

---

### Task 4: The driver's state: paths, stop file, session counts, lock, status

**Files:**
- Create: `src/state/{mod,stop,counts,lock,status}.rs` (`pub mod state;` in `src/lib.rs`); add the `fcntl` feature to `nix` in `Cargo.toml`
- Test: `tests/state.rs`

**Interfaces:**
- Produces:
  - `pub struct StatePaths { pub dir: PathBuf }` with `for_build(cfg) -> StatePaths` (`<state>/<build>`), `driver_log()`, `logs()`, `stop()`, `counts()`, `status()`, `accept_config()`, `session_log(area, started: OffsetDateTime) -> PathBuf` (`logs/area-<area>-<YYYYMMDDTHHMMSSZ>.jsonl`), `last_session_start(area) -> Option<OffsetDateTime>` (the newest such log's time, across runs), and `ensure() -> io::Result<()>` (creates the folders, mode `0700`).
  - `pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()>`.
  - `pub enum StopMode { Session, Area }`; `read_stop(&StatePaths) -> Result<Option<StopMode>, StateError>` (a file holding anything but `session` or `area`, trimmed, is an error); `write_stop`, `clear_stop`.
  - `pub struct Counts` with `load(&StatePaths) -> Result<Counts, StateError>` (missing file → empty; unparseable → error), `used(area) -> u32`, `granted(area) -> u32`, `record_session(area)`, `grant(area, n: u32)`, `allowed(area, max: u32) -> bool` (`used < max + granted`), `save(&StatePaths)`. File: TOML, `[areas."<id>"] used = n, granted = m`.
  - `pub struct RunLock` with `acquire(build, uid) -> Result<RunLock, StateError>` (non-blocking; held → `StateError::Locked`), `is_held(build, uid) -> Result<bool, StateError>`; the folder `/run/user/<uid>/factoryctl/` is created `0700`. A test-only constructor takes the runtime folder.
  - `pub struct DriverStatus { run, mode: "foreground"|"background", area: Option<String>, session: Option<u32>, session_started: Option<String>, last_exit: Option<i32> }` with `read`/`write` (`driver.json`, atomic).
  - `#[derive(thiserror::Error)] pub enum StateError` naming the file in every variant.

- [ ] **Step 1: Write the failing tests:** `stop_round_trip`; `stop_garbage_is_error`; `counts_survive_reload`; `allowed_uses_grants` (max 8, used 8, granted 2 → allowed until used 10); `corrupt_counts_refused`; `atomic_write_leaves_no_temp`; `lock_excludes_second` (second `acquire` → `Locked`, `is_held` true); `lock_freed_when_dropped` (drop the first lock: `is_held` false, `acquire` succeeds; an `flock` is released by the kernel when its holder exits, so a crashed driver frees it too); `last_session_start_from_logs` (logs `area-07-20261123T101500Z.jsonl` and `…T120000Z…` → 12:00:00; none → `None`); `status_round_trip`; `session_log_name` (`area-07-20261123T101500Z.jsonl`).
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement** (`nix::fcntl::Flock` with `LockExclusiveNonblock`). **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** — `git commit -m "State: the stop file, session counts, the run lock and the driver's status, written atomically"`.

---

### Task 5: Events, the driver log and notifications

**Files:**
- Create: `src/events.rs`, `src/notify.rs` (`pub mod` both)
- Test: `tests/events.rs`, `tests/notify.rs`

**Interfaces:**
- Produces:
  - `pub enum Event` — one variant per row of `docs/04` "The events and their fields", with exactly those fields; reasons as enums serialised to the fixed snake_case words (`SessionEndReason`, `WaitReason`, `OwnerReason`, `RunEndReason`). `OwnerReason` also has `stray_process` (Task 8 needs it; adding a word keeps `format: 1`).
  - `pub struct Envelope { format: u32 (=1), time: String, build: String, run: String, #[serde(flatten)] event: Event }` serialised with `"event": "<snake_case name>"`.
  - `pub struct EventLog` — `open(&StatePaths, build, run) -> io::Result<EventLog>`, `write(&self, event: Event) -> io::Result<()>` (one line, appended, flushed), `last_time()`.
  - `pub fn read_events(path) -> Result<Vec<Envelope>, …>` skipping lines that do not parse (counted, not fatal); `pub fn render_text(&Envelope) -> String` (`2026-11-23 10:15:00Z  area 07: session 3 started (logs/area-07-….jsonl)`, one line per event, the reason and detail spelled out).
  - `pub trait Notifier { fn notify(&self, title: &str, message: &str); }` (never fails: errors are logged by the caller's `EventLog` as a plain note); `pub struct Ntfy { server, topic }` running `curl -fsS -m 10 -H "Title: <title>" --data-binary @- <server>/<topic>` with the message on standard input (argv only, no shell); `pub struct NoNotify`.
  - `pub fn notifies(&Event) -> bool` — `run_started`, `area_built`, `stopped_for_owner`, `run_ended`: yes; the rest: no.
  - `pub struct SilenceWatch` — `start(notifier, log_path, silent_hours, clock) -> SilenceWatch` on its own thread, checking every minute; one notification per silence (re-armed by the next event); stops on drop.

- [ ] **Step 1: Write the failing tests:** `event_json_shape` (each variant's JSON equals a literal, including `format`, `run`, `event`); `unknown_lines_skipped`; `render_each_event` (a table, one row per variant); `notifies_table`; `ntfy_argv` (the exact argument vector, built by a pure `ntfy_args(server, topic, title)`; no process run); `silence_fires_once` (a fake clock and a recording notifier: silent for 6h → one notification; still silent → none; an event then 6h more → one more).
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement.** **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** — `git commit -m "Events: the driver log as JSON lines, its text view, and notifications"`.

---

### Task 6: The session client and its protocol

**Files:**
- Create: `src/session.rs` (`pub mod session;`)
- Modify: `docs/04-commands.md` (`factoryctl session`: the protocol below, **Decided**)
- Test: `tests/session.rs`

**The protocol** (write it into `docs/04` exactly):
- **Request:** one line, UTF-8, ending `\n`: `session <build> <area>` or `doctor <build>`.
- **Reply:** lines. A line starting `factoryctl: ` is a control line; every other line is output (for `session`, the session's stream-json; for `doctor`, the check lines) and goes to the log as it is.
- **Control lines:** `factoryctl: refused <reason>` (the root step refused, for example a changed configuration: the session did not start); `factoryctl: accepted <paths>` (the root step recorded a new baseline after `accept config`); `factoryctl: exit <n>` (the session's or doctor's exit code).
- **The exit line counts only as the last line before the connection closes.** A control line anywhere else is output, logged, and ignored: the session runs as the build user and can print anything. A connection that closes without an exit line is a failed session.

**Interfaces:**
- Produces:
  - `pub enum SessionReply { Exited(i32), Refused(String), Closed }` and `pub struct SessionRun { pub reply: SessionReply, pub accepted: Option<String> }`.
  - `pub trait SessionStarter { fn session(&self, build: &str, area: &str, log: &Path) -> Result<SessionRun, String>; fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String>; }`.
  - `pub struct SocketStarter { pub path: PathBuf }` (`/run/factoryctl/session-<build>.sock` by default): connects, writes the request, copies output lines to `log` as they arrive, and applies the rules above.
  - `pub fn end_reason(reply: &SessionReply, log: &Path) -> SessionEndReason` — `Exited(0)` → `finished`; otherwise `usage_limit` when the log's last `result` object has `is_error: true` and its text, or any `system` event with `subtype: "api_retry"`, mentions a usage or rate limit (*to verify*: the exact fields, `reference/claude-code-notes.md`; a wrong answer only changes the event's reason, never the behaviour: both wait `wait_minutes`); otherwise `failed`.
  - A test fake: `tests/common` gains `FakeStarter` (scripted replies and a call log) for Tasks 8 and 9.

- [ ] **Step 1: Write the failing tests** against a real `UnixListener` in a temp dir, served by a test thread: `request_line_exact`; `output_logged_verbatim`; `exit_line_only_when_last` (output `…`, `factoryctl: exit 0`, more output, `factoryctl: exit 1` → `Exited(1)`, and the first exit line is in the log); `refused_reply` → `Refused("configuration changed: …")`; `accepted_noted`; `closed_without_exit` → `Closed`; `socket_missing` → `Err` naming the path; `end_reason_table` (logs with a `result` success, a usage-limit `result`, an `api_retry`, plain failure).
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement.** **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** — two commits: `git commit -m "Session: the socket client and its reply rules"` and (docs only) `git commit -m "Docs: the session socket's request and reply"`.

---

### Task 7: One pass over one area

**Files:**
- Create: `src/driver/area.rs` (`pub mod driver;` with `mod area;` re-exported)
- Test: `tests/driver_area.rs`

**Interfaces:**
- Consumes: `is_built`/`Built`, `area_issue`, `area_pr`, `run_gate`/`GateOutcome`, `mark_built` (plans 2, Task 3).
- Produces: `pub enum Next { Built { pr: u64 }, Merged { pr: u64, sha: String }, NeedsOwner(OwnerReason, String), Session(Option<(WaitReason, String)>) }` (`Session(Some(…))` when the gate said "not yet", for the `gate_waiting` event) and `pub fn area_pass(gh, clock, cfg, protected, area, last_session_start: Option<OffsetDateTime>) -> Next`:
  1. no area issue → `Session(None)` (the runbook's first session creates it, as in M39);
  2. `is_built`: `Yes` → `Built`; `LabelWithoutMerge` → `NeedsOwner(label_without_merge, …)`; a `GhError` → `NeedsOwner` with the error as detail;
  3. the issue labelled `needs_decision` → `NeedsOwner(needs_decision, …)`;
  4. no open PR → `Session(Some(no_pr))`;
  5. `run_gate` with `last_session_start` (from `StatePaths::last_session_start`; `None` → the Unix epoch, so any owner comment counts as unread): `Merged` → `mark_built`, then `Merged` (a `mark_built` error → `NeedsOwner`; the merge stands); `NeedsOwner(text)` → `NeedsOwner` with the reason word for the text; `NotYet(text)` → `Session(Some(reason word, text))`: every "not yet" means another session (`docs/06` layer 3).

  The reason words come from a pure `gate_reason(text) -> Reason` over plan 2's reason texts (`ruling_unread`, `checks`, `checks_failed`, `changed`, `draft`, `merge_failed`; `wrong_branches`, `short_file_list`, `protected_path`, `needs_decision`), table-tested; a text it does not know maps to `NeedsOwner` (fails closed).

- [ ] **Step 1: Write the failing tests** (`FakeGh`, a fake clock): `no_issue_means_session`; `built_skipped`; `label_without_merge_needs_owner`; `needs_decision_needs_owner`; `no_pr_means_session`; `gate_merges_then_marks_built` (the label and comment calls present); `mark_built_failure_needs_owner`; `ruling_means_session` (`Session(Some(ruling_unread))`); `red_checks_mean_session`; `no_session_yet_counts_every_ruling`; `protected_path_needs_owner`; `github_error_needs_owner`; `gate_reason_table` (every plan 2 reason text, and an unknown one).
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement.** **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** — `git commit -m "Driver: one pass over an area, from GitHub's facts to the next step"`.

---

### Task 8: The loop

**Files:**
- Create: `src/driver/mod.rs` (the loop)
- Test: `tests/driver_loop.rs`

**Interfaces:**
- Consumes: Tasks 2–7.
- Produces:
  - `pub trait ProcessProbe { fn build_user_processes(&self, user: &str) -> Result<Vec<u32>, String>; }` with `ProcProbe` reading `/proc/*/status` (`Uid:` real uid of the user).
  - `pub trait Tamper { fn check(&self) -> Result<Vec<String>, Vec<String>>; }` with `RealTamper` over `tamper_check` (the checkout against the base branch).
  - `pub struct Driver<'a> { gh, clock, starter, notifier, probe, tamper, cfg, protected, paths, log: EventLog }` and `pub fn run_driver(d: &Driver, from: Option<&str>) -> RunEnd` where `pub struct RunEnd { pub code: u8, pub reason: RunEndReason }`.

Behaviour (`docs/03`, `docs/04` `run`): for each area from `from` (or the first not built): loop { read the stop file: `session` → remove it, end 0 `stop_session`; `area` → remove it and end 0 `stop_area` **only before an area starts**; `area_pass` → `Built`/`Merged` next area, `NeedsOwner` end 3, `Session(w)` → write `gate_waiting` when `w` is `Some`; if `!counts.allowed(area, max)` end 4 `sessions_used_up`; stray processes → end 3 `stray_process`; tamper failure → end 3 `tamper` (accepted folder links logged); record the session in the counts **before** starting it; write `driver.json`; start it; `Refused` → end 3 `config_changed`; a non-zero or closed session → wait `wait_minutes` (stop file checked after the wait); loop }. All areas built → end 0 `built`. Every step writes its event; `run_ended` last.

- [ ] **Step 1: Write the failing tests** (FakeGh, FakeStarter, fake clock, fake probe and tamper, a temp state dir): `all_built_exits_0`; `session_then_merge`; `needs_owner_exits_3`; `sessions_used_up_exits_4`; `grant_allows_more`; `session_stop_removes_file` (exit 0, file gone, `run_ended` `stop_session`); `area_stop_waits_for_merge` (stop written during area 07's session; 07 still gets sessions until merged; then exit 0 before 08, file gone); `refused_exits_3_config_changed`; `failed_session_waits` (one `sleep(wait_minutes)`); `stray_process_exits_3`; `tamper_failure_exits_3`; `resume_counts_interrupted_session` (counts saved before the start: a starter that errors mid-way leaves the count incremented); `events_in_order` (the event names of a two-area run).
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement.** **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** — `git commit -m "Driver: the loop over areas, with stops, session limits and waits"`.

---

### Task 9: The checks before the loop

**Files:**
- Create: `src/driver/preflight.rs`
- Test: `tests/preflight.rs`

**Interfaces:**
- Produces: `pub fn preflight(d: &Driver, env: &dyn Fn(&str) -> Option<String>, meta: &dyn ConfigMeta) -> Result<RunLock, Vec<String>>`, where `pub trait ConfigMeta { fn owner_and_mode(&self, path: &Path) -> io::Result<(u32, u32)>; fn uid_of(&self, user: &str) -> Option<u32>; fn current_uid(&self) -> u32; }`. It runs `docs/04` `run`'s checks 1–11 in order, collecting every failure (except that a failed lock stops at once), plus: the driver token's login is not `[gate] owner` (question 25); the state files parse (`sessions.toml`, a stop file). Creates the integration branch and the labels (checks 7, 11) only when every earlier check passed.

- [ ] **Step 1: Write the failing tests:** `config_not_root_owned` (owner uid 1000 → refused); `config_writable_by_group` (mode `0664` → refused); `wrong_user` (current uid ≠ the driver user's); `second_run_refused` (lock held → exactly one message, naming the lock); `api_key_refused`; `runbook_missing`; `socket_doctor_failing` (FakeStarter's doctor exit 1 → its lines in the message); `pending_stop_refused` (says `factoryctl stop clear m39`); `stray_process_refused`; `rulesets_missing` (FakeGh); `sha256_refused`; `tamper_refused`; `owner_token_refused` (`token_login` = owner); `corrupt_counts_refused`; `all_pass_creates_branch_and_labels` (and returns the held lock).
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement.** **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** — `git commit -m "Driver: the checks before the loop, exit 5 with every problem named"`.

---

### Task 10: Commands that change state: `stop`, `grant sessions`, `accept config`, `version`, and the standard options

**Files:**
- Modify: `src/cli.rs`, `src/main.rs`; create `src/commands/{mod,stop,grant,accept,version}.rs`
- Test: `tests/commands.rs`, `tests/cli.rs` (add)

**Interfaces:**
- Produces: `cli.rs` gains every command of `docs/04`'s table except `init`, `doctor`, `setup`, `info` and `session`, in the sentence form (a mode-less invocation of a command with modes prints the modes and exits 2). Global: `--color <auto|always|never>`, `-V`/`--version` (same line as `version`), `-h`/`--help`. `commands::load(build) -> Result<(BuildConfig, StatePaths), String>` loads from `CONFIG_DIR` with `SystemHomes`.
  - `stop session|area|clear|status <build>`: write, remove, or show the stop file and say when it takes effect.
  - `grant sessions <build> <area> --count <n>`: refuses an unknown area and `n < 1`; adds to `granted` in `sessions.toml`; appends a `sessions_granted` event (`area`, `count`) to `driver.log` and notifies (`docs/04`: "the log and a notification record it").
  - `accept config <build>`: writes `accept-config` in the state (the root step reads it in 3b); appends a `config_accept_requested` event and notifies; says it applies at the next session.
  - Both new events are added to `docs/04`'s events table in this task (a new event keeps `format: 1`); Task 5's `Event` gains the two variants here, and `notifies` is true for both.
  - `version [--json]`: `factoryctl <version> (<commit>, built <date>; tested with Claude Code <version>)`; commit and date from `build.rs` (`git rev-parse --short HEAD`, or `unknown` when not in a git checkout), the Claude Code version a constant `TESTED_CLAUDE_CODE`, the newest version `reference/claude-code-notes.md` records as tested; `--json` adds `config_format: 1` and `event_format: 1`.

- [ ] **Step 1: Write the failing tests:** `stop_modes_print_when` (temp state); `grant_logs_event`; `accept_logs_event`; `stop_without_mode_exits_2`; `grant_refuses_unknown_area`; `grant_refuses_zero`; `grant_adds`; `accept_writes_request`; `version_line_shape`; `version_json_has_formats`; `dash_v_equals_version`; `unknown_command_exits_2`; `no_color_respected` (with `NO_COLOR=1` no escape codes in `stop status` output).
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement.** **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** — `git commit -m "Commands: stop, grant sessions, accept config, version, and the standard options"`.

---

### Task 11: Commands that read: `log`, `watch`, `events`, `list`, `status`, `rulings`

**Files:**
- Create: `src/commands/{log,watch,list,status,rulings}.rs`
- Test: `tests/commands.rs` (add)

**Interfaces:**
- Consumes: `read_events`, `render_text` (Task 5), `RunLock::is_held`, `DriverStatus` (Task 4), plan 2's lookups and `owner_comment_since`.
- Produces:
  - `log show <build> [--lines <n>]` (default 20) and `log follow <build>`: rendered events; `follow` polls the file each second and prints new lines, until interrupted.
  - `watch text|raw <build> [<area>]`: the newest session log (all areas or one), its last 20 entries, then follows, switching to a newer log with a `=== <file> ===` header; `text` prints each assistant message's text and one line per tool call (`→ <tool>: <command | file_path | description>`), skipping lines that are not JSON.
  - `events <build>`: the current run's events from `driver.log` as they are, then follows.
  - `list [--json]`: every configured build: repository, driver running (lock held), last exit (from `driver.json`), pending stop; "not readable as `<user>`" where the state cannot be read.
  - `status <build> [--json]`: the driver part (running, mode, area, session, its start, the last log line, pending stop, pending accept, grants) and the GitHub part per area (built with PR, in progress with its branch's last commit and its PR's checks, blocked, not started; the integration branch behind `main`); a built area with no branch is normal.
  - `rulings <build> [<area>]`: the owner's comments on each area issue, oldest first, each `read` or `not yet read` against the area's last session start (from the session logs' names), with an edited comment counted by `updated_at`.
  - Follow modes take a `Clock` and an `until: &dyn Fn() -> bool` so tests stop them.

- [ ] **Step 1: Write the failing tests:** `log_show_last_n`; `log_follow_prints_new_lines` (a test writes two events while it follows; stop after them); `watch_text_renders_tool_calls` (a session-log fixture with a text message, a `Bash` call, an `Edit` call and a non-JSON line); `watch_switches_logs`; `events_passes_json_through`; `list_shows_running_and_stop`; `list_json_shape`; `status_json_shape` (FakeGh, temp state); `status_built_area_without_branch_ok`; `rulings_marks_unread` (one comment before the session start, one after, one edited after).
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement.** **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** — `git commit -m "Commands: log, watch, events, list, status and rulings"`.

---

### Task 12: `run foreground|background`

**Files:**
- Create: `src/commands/run.rs`, `packaging/systemd/factoryctl-driver@.service`
- Test: `tests/commands.rs` (add)

**Interfaces:**
- Consumes: Tasks 4–9.
- Produces:
  - `run foreground <build> [--from <area>]`: builds the real `Driver` (`GhCli`, `SystemClock`, `SocketStarter`, `Ntfy`/`NoNotify`, `ProcProbe`, `RealTamper`), runs `preflight` (failure: print every problem, exit 5), then `run_driver` with a `SilenceWatch`, printing each event's text line as it is written; exits with `RunEnd.code`. `--from` must name a configured area (exit 2 otherwise).
  - `run background <build> [--from <area>]`: runs `preflight` in the terminal first (then releases the lock), then `systemctl --user enable --now factoryctl-driver@<build>.service` (with `--from` passed through an environment file `<state>/<build>/from`, removed by the driver once read), prints how to follow it, exits 0. The driver disables its own service when it ends (`systemctl --user disable factoryctl-driver@<build>.service`), so it does not start at the next boot.
  - The unit: `ExecStart=/usr/bin/factoryctl run foreground %i`, `Restart=no`, `WantedBy=default.target`; installed by the `.deb` (plan 5) to `/usr/lib/systemd/user/`.
  - `pub fn systemctl_args(action, build) -> Vec<String>` (tested; no process run in tests).

- [ ] **Step 1: Write the failing tests:** `from_unknown_area_exits_2`; `systemctl_args_enable` and `_disable`; `unit_file_contents` (the packaged unit's `ExecStart`, `Restart=no`, `WantedBy`); `foreground_wiring` (a `run_with(Driver, …)` seam taking fakes: a one-area build merges → exit 0, events printed).
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement.** **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** — `git commit -m "Commands: run foreground and background, and the driver's user service"`.
