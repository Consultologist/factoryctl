# Plan 4a: `doctor` and `info` Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `factoryctl doctor <build>` checks everything a build depends on and says how to fix
what is wrong: completely when an admin runs it with `sudo`, and as far as the driver user can see
when the driver user runs it. `factoryctl info [<build>] [--json]` reports what is installed and
where.

**Architecture:** a new `src/doctor/` module builds a streamed report of check lines (`✓`, `✗`,
`!`). The checks are grouped by what they read: the driver half (config, users, state, units,
template, tools, managed settings, GitHub, and the build user's side over the session socket), and
the root half (passwords, sudo rights, sshd, credential files, cron and `at`, signing-key expiry,
the real home). Run as root, `doctor` makes the root half itself, then runs the driver half as a
child process with the driver user's uid, groups and a clean environment. `run`'s existing
read-only checks (`src/driver/preflight.rs`) are shared, not copied. `info` reuses the doctor's
probes (versions, paths, the installed units) and judges nothing.

**Tech Stack:** Rust 1.99+, `clap`, `serde_json`, `nix`, `time`, `sha2` (already used by the
fingerprint), `tempfile` in tests. GitHub through `gh api` (`GhCli`), tests through `FakeGh`.

**Spec:** [docs/04-commands.md](../../04-commands.md): the sections `factoryctl doctor <build>`
(the check table) and `factoryctl info [<build>] [--json]`, and the "doctor over the socket"
paragraph under `factoryctl session`. Also [docs/07](../../07-build-server.md) (accounts, the
session service, the session's home, GitHub access, Claude Code) and
[docs/guard-hook.md](../../guard-hook.md). The owner's decisions made while writing this plan are
in **Decisions** below. They are binding, and Task 11 writes them into the docs. What the plan
inherits is in `TODO/2026-11-24-plan-3c-carried.md`, `TODO/2026-11-24-plan-3b-carried.md`,
`TODO/2026-11-23-plan-3a-carried.md`, `TODO/2026-11-23-plan-2-carried.md` and
`TODO/2026-11-23-plan-1-carried.md` (each item's place below).

## Decisions (the owner, 2026-11-24)

1. **Plan 4 is three plans:**
   - 4a is `doctor` and `info` (this plan);
   - 4b is `init ask|file`;
   - 4c is `setup`.
2. **`doctor` has two halves, and one command.**
   - **Run as root** (`sudo factoryctl doctor <build>`), it makes the root-only checks, then runs
     the driver half as the driver user, in a child with that user's uid, gid, supplementary
     groups and a clean environment. The result is one report and one exit code.
   - **Run as the driver user,** it makes the driver half only. In place of the root-only checks
     it prints one line: `! <n> checks need root (<names>): sudo factoryctl doctor <build>`.
   - **Run as anyone else,** it refuses, saying both ways to run it, and exits 1.
   - There is no new mode. docs/04's "Run as" column becomes "driver user; an admin with `sudo`
     for the full check".
3. **The credentials folder stays root `0700`.**
   - The root half checks the credential files.
   - The driver half checks only the folder's own owner and mode.
   - Making the folder `0710 root:factoryctl-drivers`, so the driver half could check the files'
     modes, is noted as a later option in the 3c TODO note.
4. **`doctor` never connects to the session socket while an accept request is pending.**
   - It prints `✗ session service: an accept request is pending…` and does not connect.
   - `doctor` writes nothing to the driver's state or log.

## Rulings made writing this plan (each is the planner's; the owner can overturn)

- **R1. `run`'s preflight has the same defect as `doctor`** (found reading `src/driver/preflight.rs`
  for this plan). Check 5 sends a `doctor` request while an accept request may be pending. The root
  step accepts it at preflight and records the baseline with the request's nonce, and the driver
  does not log it. The first session then finds the same request already used and stops the build
  for the owner.
  - **The fix (Task 3):** one rule for every doctor connection. Check 5 skips the doctor request
    while an accept request is pending; the first session's root step decides, and the driver logs
    it.
  - **Cost if wrong:** that run's preflight does not test the build user's side. The first session
    does, a few seconds later.
- **R2. The baseline is checked through the doctor connection,** not read.
  - The baseline is root's `0600`, so it cannot be read.
  - **Why the connection's first line answers it:**
    - **`ready`:** the template and the persistent folders' repositories match the baseline;
    - **`refused`:** the line names the change, a missing baseline, or anything else the root
      step refused for.
  - **Cost:** none found. It is the exact check every session gets.
- **R3. The real home is compared with the template by content, in the root half.**
  - **The items compared:**
    - the files `.claude.json` and `.gitconfig`;
    - the folders `.claude`, `.config/git` and `.config/gh`;
    - `.ssh/config`.
  - **How they are read:** through the fingerprint's no-follow reader (`collect_tree`), and single
    files with `O_NOFOLLOW`, bounded.
  - **Result:** a warning listing the items that exist and differ.
  - **Cost:** root reads build-user files. That reader was built and reviewed for exactly that (the
    root step).
- **R4. The build user's write access under `/usr` and `/opt`** (plan 2's note) is checked on the
  folders where a planted file matters, not by walking the whole tree:
  - `/usr`, `/usr/bin`, `/usr/sbin`, `/usr/lib`, `/usr/local`, `/usr/local/bin`, `/usr/local/lib`
    and `/usr/local/sbin`;
  - `/opt` and every folder directly in `/opt`.

  Each must be root's, not writable by group or others, and not a link (`/usr/sbin` and the like
  may be links on merged-`/usr` systems: a link is accepted when it is root's and points within
  `/usr`).
  - **Cost:** a writable folder deeper down is not seen.
  - **Why it is enough:** the tamper check accepts links to files there, and a whole walk of `/usr`
    is over 100,000 entries.
- **R5. `enabledPlugins` is not checked.** The config does not name the runbook's plugins, so
  nothing says which plugins should be enabled. Carried to 4b, whose `init` asks for them.
- **R6. The session token's "cannot read interaction limits or secrets" rows are not in 4a.** They
  need the session token, which only the build user's side has. That would change the wrapper's
  fixed doctor checks, so they are carried to the plan 4 notes.
- **R7. Environments' deployment branches are compared with the build's `base_branch`.** docs/04
  says `main`; M39's base branch is `main`.
- **R8. The Claude Code token's age stands in for its expiry.**
  - **Warn** when `claude-token`'s modification time is older than 330 days.
  - **The validity** is "about a year", *to verify*.
  - **The 330-day constant** is named and documented as such.
- **R9. `doctor` has no `--json` in 4a.** docs/04's `--json` list is `status`, `info`, `list` and
  `version`.

## Global Constraints

- Every check line is one of these, written as the check ends (the driver half streams to the
  terminal):
  - `✓ <name>` or `✓ <name>: <detail>`;
  - `✗ <name>: <fix>`;
  - `! <name>: <warning>`;

  The one reminder line: `! <n> checks need root (<name>, <name>, …): sudo factoryctl doctor <build>`.
- Exit 0 when no line is `✗`, else 1; a usage error is 2 (clap's). Warnings and the reminder never
  change the exit code.
- Colour through `commands::Style` only: `✓` green, `✗` red, `!` yellow. With `--color never`, a
  pipe or a non-empty `NO_COLOR`, there is no escape byte.
- `doctor` is read-only:
  - it never writes the driver's state, the log, GitHub, or any file;
  - its only temporary files are the signing check's, inside the build user's side, which already
    exists;
  - it never calls `ensure_labels` or `ensure_integration_branch`.
- Every child process `doctor` or `info` runs:
  - is named by an absolute path;
  - has standard input `/dev/null`;
  - has its environment cleared, then `PATH=/usr/local/bin:/usr/bin` and `LC_ALL=C` set;
  - has at most 15 seconds before it is killed and reported as "did not finish in 15 s".
- Except: `gh` runs through `GhCli`, as `run` runs it, so it keeps the driver user's environment
  for its login.
- The fixed values:
  - the tools `/usr/local/bin/claude`, `/usr/bin/git`, `/usr/bin/ssh`, `/usr/bin/gh`,
    `/usr/bin/gpg` and `/usr/bin/sh` (`service::home::SYSTEM_TOOLS`);
  - the managed settings `/etc/claude-code/managed-settings.json`;
  - the units `/etc/systemd/system/factoryctl-session-<build>.socket` and
    `/etc/systemd/system/factoryctl-session-<build>@.service`;
  - the socket `/run/factoryctl/session-<build>.sock` (`session::socket_path`);
  - the group `factoryctl-drivers`;
  - the guard command `/usr/bin/factoryctl guard`;
  - Claude Code at least `2.1.295` (for `onFailure`); tested with `TESTED_CLAUDE_CODE`
    (`commands::version`).
- No `unwrap` or `expect` on anything read from outside the process: files, command output,
  GitHub, the config.
- No secret is ever printed: a credential file's content never reaches a line, only its name,
  owner, mode, age or key expiry.
- Messages printed are sentences that say what to do (docs/04's rule). A line's `<name>` is a short
  lowercase label (`config`, `users`, `session service`, …).
- Before every commit:
  - `cargo fmt --check`;
  - `cargo clippy --all-targets -- -D warnings`, with and without `--features panic-test`;
  - `cargo test` and `cargo test --features panic-test`.

  Commits are signed with the owner's key (`git commit --gpg-sign=<key id from the dispatch>`),
  never amended (fix forward), with no AI attribution. A check is judged by its exit status,
  never through a pipe that hides it.

## Review Focus

1. **A probe that hangs:** `gh`, `claude --version`, `sudo -l` or `sshd -T` never answering. The
   check must end at its 15 s limit with a `✗`, and `doctor` carry on. Pinned in Task 1 (the
   runner's timeout test with `/usr/bin/sleep`).
2. **A missing or unreadable account** (no driver user, no build user, no
   `factoryctl-drivers` group) when run as root. There must be no privilege drop and no panic: a
   `✗` naming the account, and exit 1. Pinned in Task 8.
3. **A link where a file is expected:** for example, the real home's `.claude.json` linking to
   `/etc/shadow`, or a unit file that is a link. It must never be followed or its target printed.
   Pinned in Tasks 5 and 8.
4. **An accept request that appears between the pending check and the connection:** the reply is
   then `accepted`. That must be a `✗` naming the spent request, never a `✓`. Pinned in Task 3.
5. **Output to a pipe:** `doctor m39 | cat`. There must be no escape bytes, and lines must arrive
   as each check ends, not at the end. Pinned in Task 1.

---

## File structure

| File | Responsibility |
|---|---|
| `src/doctor/mod.rs` | `doctor_main`: who runs it (root, driver, other), the order of the sections, the exit code |
| `src/doctor/report.rs` | `Report`: writes each line as it is added, collects the root-only names, says whether anything failed |
| `src/doctor/sys.rs` | `Sys` (the system behind the checks), `Users`, `Runner` and their real and fake forms |
| `src/doctor/local.rs` | the driver half's local rows: config, users, groups, lingering, runtime folder, `hidepid`, state modes, `XDG_STATE_HOME`, checkout paths, area ids, `/usr` and `/opt`, disk, reboots |
| `src/doctor/service.rs` | the units, the socket, the template, the credentials folder, the tools, Claude Code's version, the managed settings, `/etc/gitconfig` |
| `src/doctor/github.rs` | the GitHub rows beyond `run`'s: approving reviews, secrets, environments, interaction limits, workflow permissions, `checks: write`, integration branch, labels |
| `src/doctor/remote.rs` | the build user's side over the socket, and the pending-request refusal |
| `src/doctor/root.rs` | the root half's rows: passwords, sudo, cloud-init's rule, sshd, credential files, cron and `at`, the token's age, the signing key's expiry, the real home |
| `src/doctor/drop.rs` | the driver half as a child: the command, its environment, the privilege drop |
| `src/doctor/probe.rs` | shared with `info`: tool versions, the installed units' credential ids, `systemctl is-enabled` |
| `src/commands/info.rs` | `info`'s report, text and `--json` |
| `src/driver/preflight.rs` | (modified) the read-only checks exposed with names; check 5's pending-request rule |
| `src/session.rs` | (modified) a doctor reply carrying `accepted` is an error |
| `src/cli.rs`, `src/main.rs`, `src/lib.rs`, `src/commands/mod.rs` | wiring |
| `tests/doctor_*.rs`, `tests/info.rs`, `tests/preflight.rs`, `tests/session.rs` | table tests |
| `tests/container/run.sh` | rows for `sudo factoryctl doctor` and the privilege drop under real users |

---

### Task 1: The report, the system seam, and the command

**Files:**
- Create: `src/doctor/mod.rs`, `src/doctor/report.rs`, `src/doctor/sys.rs`
- Modify: `src/lib.rs` (`pub mod doctor;`), `src/cli.rs`, `src/main.rs`
- Test: `tests/doctor_report.rs`

**Interfaces:**
- Produces, in `src/doctor/report.rs`:
  ```rust
  pub struct Report<'a> { /* out, style, needs_root names, failed */ }
  impl<'a> Report<'a> {
      pub fn new(out: &'a mut dyn std::io::Write, style: crate::commands::Style) -> Self;
      pub fn pass(&mut self, name: &str, detail: &str);      // "" → "✓ name"
      pub fn fail(&mut self, name: &str, fix: &str);
      pub fn warn(&mut self, name: &str, warning: &str);
      pub fn needs_root(&mut self, name: &str);              // collected, not written
      pub fn failed(&self) -> bool;
      pub fn needs_root_names(&self) -> &[String];
      /// Writes the reminder line when any name was collected (driver half run directly).
      pub fn finish_reminder(&mut self, build: &str);
  }
  ```
  Each `pass`/`fail`/`warn` writes its line at once and flushes. A write error to `out` is ignored
  for the line and makes `failed()` true. A multi-line text is written with each further line
  indented four spaces.
- Produces, in `src/doctor/sys.rs`:
  ```rust
  pub struct UserInfo { pub name: String, pub uid: u32, pub gid: u32, pub home: PathBuf }
  pub trait Users {
      fn user(&self, name: &str) -> Option<UserInfo>;
      fn group_gid(&self, name: &str) -> Option<u32>;
      fn group_name(&self, gid: u32) -> Option<String>;
      /// Every gid the user is in: its primary group and the supplementary ones.
      fn groups_of(&self, user: &UserInfo) -> Vec<u32>;
  }
  pub struct SystemUsers;                    // nix::unistd::{User, Group, getgrouplist}
  pub struct Ran { pub code: Option<i32>, pub stdout: String, pub stderr: String }
  pub trait Runner { fn run(&self, argv: &[&str]) -> Result<Ran, String>; }
  pub struct SystemRunner { pub timeout: Duration }  // CHILD_TIMEOUT
  pub const CHILD_TIMEOUT: Duration = Duration::from_secs(15);
  pub struct Sys<'a> {
      /// "/" in production; a test's folder in tests: every system path is `root` joined
      /// with the path's text after its leading "/". `Sys::at(&self, "/etc/x") -> PathBuf`.
      pub root: &'a Path,
      /// Who system files must belong to: 0 in production, the test's uid in tests.
      pub owner: u32,
      pub users: &'a dyn Users,
      pub runner: &'a dyn Runner,
      pub env: &'a dyn Fn(&str) -> Option<String>,
      pub now: time::OffsetDateTime,
      /// The uid this process runs as.
      pub uid: u32,
  }
  ```
  `SystemRunner::run`:
  - refuses an `argv[0]` that is not absolute;
  - clears the environment, then sets `PATH=/usr/local/bin:/usr/bin` and `LC_ALL=C`;
  - gives the child `/dev/null` as stdin;
  - reads stdout and stderr on threads, each kept to its first 64 KiB;
  - kills the child after the timeout and returns `Err("<argv[0]> did not finish in 15 s")`.
- Produces, in `src/doctor/mod.rs`:
  `pub fn doctor_main(build: &str, after_root: bool, choice: ColorChoice) -> ExitCode`, empty of
  checks in this task beyond the "who runs it" rule. Later tasks add sections through one function
  per file, called in this order:
  1. `local::driver_rows`;
  2. `service::driver_rows`;
  3. the shared `run` checks (Task 2);
  4. `github::driver_rows`;
  5. `remote::driver_rows`.

  The root half runs before all of these when the uid is 0.
- CLI: `Command::Doctor { build: String, #[arg(long, hide = true)] after_root: bool }`, with the
  doc text "Check everything the build depends on: fully with sudo, the driver user's part without".

- [ ] **Step 1: Write the failing tests** in `tests/doctor_report.rs`:
  - `lines_have_their_marks`: `pass("config","")`, `pass("users","2 users")`,
    `fail("tools","make it root's")` and `warn("server","a reboot is pending")`, with
    `Style::resolve(ColorChoice::Never, false, None)`, write exactly
    `"✓ config\n✓ users: 2 users\n✗ tools: make it root's\n! server: a reboot is pending\n"`.
  - `failed_only_on_fail`: after `pass` and `warn`, `failed()` is false; after one `fail` it is
    true.
  - `reminder_collects_names`: after `needs_root("passwords")` and `needs_root("sudo")`,
    `finish_reminder("m39")` writes exactly
    `"! 2 checks need root (passwords, sudo): sudo factoryctl doctor m39\n"`. With no names, it
    writes nothing.
  - `needs_root_does_not_fail`: `needs_root` alone leaves `failed()` false.
  - `multi_line_text_indented`: `fail("x","a\nb")` writes `"✗ x: a\n    b\n"`.
  - `colours_when_asked`: with `ColorChoice::Always`, the `✓` line holds `"\x1b["`; with `Never`,
    no line does.
  - `streams_each_line`: with a writer that records each `flush`, every line is flushed before the
    next is added.
  - `runner_times_out` (a test of `SystemRunner` with `timeout: 1 s`):
    `run(&["/usr/bin/sleep","30"])` returns `Err` containing `"did not finish"` within 5 s.
  - `runner_refuses_relative`: `run(&["sleep","1"])` is `Err`.
  - `runner_clears_environment`: `run(&["/usr/bin/env"])` prints exactly the two lines
    `PATH=/usr/local/bin:/usr/bin` and `LC_ALL=C`, in either order.
  - `runner_stdin_is_null`: `run(&["/usr/bin/cat"])` returns at once with empty stdout.
  - `sys_at_joins_under_root`: with `root = /tmp/x`, `at("/etc/a")` is `/tmp/x/etc/a`; with
    `root = /`, it is `/etc/a`.
- [ ] **Step 2: Run them and see them fail** (`cargo test --test doctor_report`: the module does
  not exist).
- [ ] **Step 3: Implement** `report.rs` and `sys.rs` as in the Interfaces block. Then implement
  `doctor_main`'s "who runs it" rule:
  1. Load the config with `commands::load`; on error print it and exit 1.
  2. Look up the driver user with `SystemUsers`.
  3. If uid 0: in this task, print nothing more; Task 8 adds the root half and the child.
  4. If the uid is the driver's: run the driver half (empty for now); unless `after_root`, call
     `finish_reminder`.
  5. Otherwise print `factoryctl: error: doctor runs as the driver user <driver> (sudo -u <driver>
     factoryctl doctor <build>), or fully as root (sudo factoryctl doctor <build>).` and exit 1.

  Wire `Command::Doctor` in `main.rs` to `doctor_main`.
- [ ] **Step 4: Add a CLI row** to `tests/cli.rs`, in its existing style: `factoryctl doctor` with
  no build exits 2; `factoryctl doctor --help` does not list `--after-root`.
- [ ] **Step 5: Run every check of the Global Constraints;** all pass.
- [ ] **Step 6: Commit** with the message `doctor: the report, the system seam and the command`.

---

### Task 2: `run`'s read-only checks, shared with `doctor`

**Files:**
- Modify: `src/driver/preflight.rs`, `src/driver/mod.rs` (re-exports)
- Test: `tests/preflight.rs` (unchanged rows must still pass), `tests/doctor_run_checks.rs`

**Interfaces:**
- Consumes: `Report` (Task 1).
- Produces, in `src/driver/preflight.rs`:
  ```rust
  /// One problem a check found, named for doctor's line.
  pub struct Named { pub check: &'static str, pub problem: String, pub transient: bool }
  /// The read-only checks of run, in run's order, with no lock taken and nothing written:
  /// the config's trust and the user (check 1), the API key (3), the checkout and runbook (4),
  /// the driver token's read of the repository (the second half of 5), the stop file (6), the
  /// build user's processes (8), the branch and tag rulesets and the hash algorithm (9, 10),
  /// the tamper check, the driver token's login (question 25), the session counts.
  pub fn read_only_checks(p: &Preflight, env: &dyn Fn(&str) -> Option<String>,
                          meta: &dyn ConfigMeta) -> Vec<Named>;
  /// The names, in order, for doctor to print a ✓ for each check without problems.
  pub const READ_ONLY_CHECKS: &[&str] = &["config", "api key", "checkout", "driver token",
      "stop file", "processes", "rulesets", "tag ruleset", "hash algorithm", "tamper",
      "token owner", "session counts"];
  ```
  `preflight` itself:
  - calls the same per-check functions in the same order, so its behaviour, its messages and every
    row of `tests/preflight.rs` stay as they are;
  - keeps the lock, check 5's doctor request and the two writes (7, 11) to itself.

  `read_only_checks` never takes the lock, never calls `p.starter`, and never writes.
- Produces, in `src/doctor/mod.rs`:
  `fn run_rows(p: &Preflight, env, meta, r: &mut Report)`. For each name in `READ_ONLY_CHECKS` it
  writes `✓ <name>`, or one `✗ <name>: <problem>` per problem. The "processes" problems are a `✗`,
  as for `run`.

- [ ] **Step 1: Write the failing tests** in `tests/doctor_run_checks.rs`, with the fakes that
  `tests/preflight.rs` already uses (`FakeGh`, a fake starter that panics if called, a fake probe,
  a fake tamper, a fake `ConfigMeta`):
  - `all_pass_gives_every_name`: on a passing setup, `read_only_checks` is empty, and `run_rows`
    writes the twelve `✓` lines in `READ_ONLY_CHECKS` order.
  - `never_calls_the_session_socket`: the starter that panics is never called.
  - `never_writes_github`: `FakeGh` records no method other than `GET`.
  - `stop_file_named`: a pending stop gives `Named { check: "stop file", .. }` whose problem
    contains `factoryctl stop clear m39`.
  - `wrong_user_named`: a current uid that is not the driver's gives a `"config"` problem.
  - `api_key_named`: `env("ANTHROPIC_API_KEY") = Some("")` gives an `"api key"` problem.
  - `no_lock_taken`: with a lock already held in `lock_dir`, `read_only_checks` gives no lock
    problem (it does not look).
- [ ] **Step 2: Run them; they fail** (`read_only_checks` does not exist).
- [ ] **Step 3: Refactor `preflight.rs`.** Each private check function returns its problems; one
  list of `(name, fn)` serves both `preflight` and `read_only_checks`, so the two cannot drift.
  Then add `run_rows` and call it in `doctor_main`'s driver half, after Task 1's sections, with
  `Preflight` built as `commands::run::real_preflight` builds it.
- [ ] **Step 4: Run `cargo test`;** `tests/preflight.rs` passes unchanged, and the new tests pass.
- [ ] **Step 5: Commit** with the message `preflight: run's read-only checks, named, for doctor`.

---

### Task 3: The build user's side over the socket, and the pending-request rule

**Files:**
- Create: `src/doctor/remote.rs`
- Modify: `src/session.rs` (`doctor_within`), `src/driver/preflight.rs` (`sessions_side`)
- Test: `tests/session.rs`, `tests/preflight.rs`, `tests/doctor_remote.rs`

**Interfaces:**
- Consumes: `Report`; `SessionStarter::doctor`; `state::read_accept_request`,
  `StatePaths::accept_config()`.
- Produces: `pub fn driver_rows(cfg: &BuildConfig, paths: &StatePaths, starter: &dyn
  SessionStarter, r: &mut Report)`.
  - **A pending request** (`read_accept_request` is `Ok(Some(_))`): writes `✗ session service: an
    accept request is pending (<path>): start the build to apply it at its first session, or
    remove the request with rm <path> to withdraw it; doctor does not connect while one is
    pending, since its connection would spend it` and does not connect.
  - **The request cannot be read:** `✗ session service: <error>`, and no connection.
  - **Otherwise it connects:**
    - **`Ok((lines, 0))`:** writes `✓ session service: the root step answered ready (the template
      and the repositories match the baseline)`, then each of the build user's lines indented two
      spaces, as they came (`✓ …`/`✗ …`), and `✓ build user's side`.
    - **`Ok((lines, code))`:** the same lines, then `✗ build user's side: exit <code>; fix what the
      lines above name`.
    - **`Err(e)`:** `✗ session service: <e>`. When `e` holds `refused`, the fix says `the root step
      refused: <reason as given>; factoryctl accept config <build> after checking the change, or
      fix what it names`.
- `doctor_within` changes: when the reply's `accepted` is `Some(a)`, it returns `Err("the doctor
  connection accepted the pending accept request <nonce> (<paths>): the change is accepted, but
  the driver did not log it; check it with factoryctl log show <build>, and run factoryctl accept
  config <build> again if the next session refuses")`.
- `preflight`'s `sessions_side` changes (ruling R1): while `read_accept_request` is `Ok(Some(_))`,
  it skips the doctor request (the first session applies the request), and still checks the
  driver token's read of the repository. A request it cannot read is a lasting problem naming the
  file.

- [ ] **Step 1: Write the failing tests.**
  - `tests/session.rs`, `doctor_reply_with_accepted_is_an_error`: a scripted socket (the file's
    existing helper) answering `factoryctl: accepted 0123…ef no change`, then two check lines and
    `factoryctl: exit 0`, makes `doctor_within` return `Err` containing `"accepted the pending
    accept request"`.
  - `tests/preflight.rs`, `pending_request_skips_doctor`: with an accept request file written
    (`nonce <32 hex>`), the starter that panics on `doctor` is not called, and preflight passes.
  - `tests/preflight.rs`, `unreadable_request_is_a_problem`: a request file that is a folder gives
    a problem naming the path.
  - `tests/doctor_remote.rs`:
    - `pending_request_refuses_without_connecting`: a request is present and the fake starter
      panics if called. The output is one line starting `✗ session service: an accept request is
      pending`, and `failed()` is true.
    - `ready_prints_build_user_lines`: the fake returns `Ok((vec!["✓ claude login", "✗ gh login:
      x"], 1))`. The output is the `✓ session service: …ready…` line, `  ✓ claude login`,
      `  ✗ gh login: x`, then `✗ build user's side: exit 1; …`.
    - `refusal_names_reason`: `Err("the doctor request was refused: no baseline recorded")` gives a
      `✗ session service:` line containing `no baseline recorded` and `factoryctl accept config
      m39`.
    - `accepted_race_is_a_failure` (Review Focus 4): the fake returns the `accepted` error above,
      and the line is `✗`, never `✓`.
- [ ] **Step 2: Run them; they fail.**
- [ ] **Step 3: Implement** the three changes, and call `remote::driver_rows` last in the driver
  half, with `SocketStarter::for_build`.
- [ ] **Step 4: Run every check;** all pass, `tests/driver_loop.rs` included (the loop's own
  request handling is unchanged).
- [ ] **Step 5: Commit** with the message `doctor and run: never spend an accept request on a
  doctor connection`.

---

### Task 4: Users, groups, state and the server (the driver half's local rows)

**Files:**
- Create: `src/doctor/local.rs`
- Test: `tests/doctor_local.rs`

**Interfaces:**
- Consumes: `Sys`, `Users`, `Report`, `BuildConfig`, `StatePaths`.
- Produces: `pub fn driver_rows(sys: &Sys, cfg: &BuildConfig, paths: &StatePaths, r: &mut
  Report)`, writing these rows in this order (fail unless marked warning):

| Name | Passes when | Fix or warning |
|---|---|---|
| `users` | both users exist, differ, and neither has uid 0 | names the missing or wrong account |
| `groups` | `factoryctl-drivers` exists; the driver user is in it; the build user is not; the build user is in none of the driver user's groups, the driver's primary group included | `sudo gpasswd -d <builder> <group>` for each shared group |
| `lingering` | `/var/lib/systemd/linger/<driver>` exists, and `/var/lib/systemd/linger/<builder>` does not | `sudo loginctl enable-linger <driver>` / `disable-linger <builder>` |
| `runtime folder` | `/run/user/<driver uid>` is a folder | names lingering as the cause |
| `process list` | `/proc/1/status` can be opened (no `hidepid` hiding pid 1) | the `hidepid` mount option, docs/07 |
| `state` | `<state>/<build>` and `logs/` are folders with mode `0700`; every regular file directly in them (and in `logs/`) is `0600`; none is a link | `chmod 600 <file>` / `chmod 700 <folder>`; a missing folder passes (`run` makes it) |
| `XDG_STATE_HOME` (warning) | unset, or `[paths] state` lies under it | docs/05 `[paths]` |
| `checkout paths` | `checkout` and `worktrees`, and every folder above them, are real paths with no link (`lstat` of each component) | names the link; docs/05 |
| `area ids` | no id ends in `.lock`, contains `..`, or is `HEAD` | git renames those admin folders, and every session would be refused |
| `system folders` | the folders of ruling R4 are as it says | `sudo chown root:root` / `sudo chmod go-w`, naming each |
| `disk` (warning) | the file systems of `[paths] state` and `checkout` are at most 85 % used (`statvfs`) | names the use |
| `reboot` (warning) | `/var/run/reboot-required` does not exist | `stop the build before rebooting` |

- [ ] **Step 1: Write the failing tests** in `tests/doctor_local.rs`. Use a temporary `root`
  (`Sys.root`) holding the needed files, `owner` = the test's uid, and a `FakeUsers` built from a
  table.
  - `users_pass`, `users_same_account_fails`, `users_root_fails`, `users_missing_fails` (the line
    names the user).
  - `groups_shared_primary_fails`: the build user is in the driver's primary group, and the fix
    names it.
  - `groups_driver_not_member_fails`, `groups_no_group_fails`, `groups_builder_member_fails`.
  - `lingering_builder_fails`, `lingering_driver_missing_fails`, `lingering_pass`.
  - `runtime_folder_missing_fails`.
  - `state_file_0644_fails` (the line names the file and `chmod 600`), `state_link_fails`,
    `state_missing_passes`.
  - `xdg_outside_warns`: `env("XDG_STATE_HOME") = Some("/elsewhere")` gives a `!` line, and
    `failed()` stays false.
  - `checkout_through_link_fails`: a link component above the checkout is named.
  - `area_id_lock_fails`: id `x.lock` fails, and so does `a..b`.
  - `system_folder_writable_fails`: `<root>/opt/tool` with mode `0777` is named.
  - `reboot_pending_warns`.
- [ ] **Step 2: Run them; they fail.**
- [ ] **Step 3: Implement `driver_rows`.**
  - Read without following links (`symlink_metadata`, and `nix::fcntl::open` with `O_NOFOLLOW`
    where a file is opened).
  - Every path goes through `sys.at`, and every owner check compares with `sys.owner`.
  - `statvfs` from `nix::sys::statvfs`.
- [ ] **Step 4: Run every check;** all pass.
- [ ] **Step 5: Commit** with the message `doctor: users, groups, state and the server`.

---

### Task 5: The session service, the template, the tools and Claude Code's settings

**Files:**
- Create: `src/doctor/service.rs`, `src/doctor/probe.rs`
- Test: `tests/doctor_service.rs`

**Interfaces:**
- Consumes: `Sys`, `Report`, `units::{render_socket, render_service}`,
  `service::home::{SYSTEM_TOOLS, check_tool_owned_by}`,
  `service::root_step::check_read_only_source` (for the template's folders up to `/`),
  `guard::tools::MCP_READ_SERVERS`, `commands::version::TESTED_CLAUDE_CODE`.
- Produces, in `src/doctor/probe.rs`:
  ```rust
  /// The ids of the installed service's LoadCredential= lines, in order; Err when the unit
  /// cannot be read. Shared by service.rs, root.rs and info.
  pub fn unit_credential_ids(unit_text: &str) -> Vec<String>;
  /// "2.1.330" from `claude --version`'s first line ("2.1.330 (Claude Code)"); None if absent.
  pub fn claude_version(sys: &Sys) -> Result<Option<String>, String>;
  /// Compares dotted numeric versions: Less, Equal, Greater; None when either is not one.
  pub fn compare_versions(a: &str, b: &str) -> Option<std::cmp::Ordering>;
  /// `systemctl is-enabled <unit>`'s first word ("enabled", "disabled", …).
  pub fn unit_enabled(sys: &Sys, unit: &str) -> Result<String, String>;
  /// The first line of `<tool> --version`.
  pub fn tool_version(sys: &Sys, tool: &str) -> Result<String, String>;
  pub const MIN_CLAUDE_CODE: &str = "2.1.295";
  pub const UNIT_DIR: &str = "/etc/systemd/system";
  ```
  `/usr/bin/systemctl` is the absolute path used.
- Produces, in `src/doctor/service.rs`: `pub fn driver_rows(sys: &Sys, cfg: &BuildConfig, r: &mut
  Report)`, writing these rows (fail unless marked warning):

| Name | Passes when |
|---|---|
| `units` | both unit files are regular files (not links), root's, not writable by group or others. The socket's text equals `render_socket(cfg)`, and the service's text equals `render_service(cfg, <build user's home>, <build uid>, <build gid>, &unit_credential_ids(<installed text>))`. On a difference the fix is `the installed unit differs from what factoryctl renders for this config: reinstall it (factoryctl setup prints how)`, plus the first differing line of each, numbered |
| `credentials named` | the installed service loads `claude-token`, `gh-token`, `signing-key`, and at least one `ssh-<alias>` |
| `socket` | `/run/factoryctl/session-<build>.sock` is a socket, mode `0660`, group `factoryctl-drivers`; `unit_enabled` of the `.socket` is `enabled` |
| `template` | `/etc/factoryctl/templates/<build>` passes `check_read_only_source(_, sys.owner, sys.root)` |
| `credentials folder` | `/etc/factoryctl/credentials/<build>` is a folder, root's, mode exactly `0700`. In the same section, `r.needs_root("credential files")` unless run after the root half |
| `tools` | each of `SYSTEM_TOOLS.all()` passes `check_tool_owned_by(_, sys.owner, sys.root)` (absolute paths joined under `sys.root` in tests) |
| `claude version` | at least `MIN_CLAUDE_CODE`; a version newer than `TESTED_CLAUDE_CODE` is a warning naming both |
| `managed settings` | the file is regular, not a link, root's, not writable by group or others, readable, at most 1 MiB, and JSON. Its values hold (below) |
| `git system config` | `/etc/gitconfig` is root's, not writable by group or others, and `/usr/bin/git config --file /etc/gitconfig --get safe.bareRepository` prints `explicit` |

  The managed settings' values, each a separate `✗` naming the key and the value expected:
  - `hooks.PreToolUse` holds an entry with `matcher` `"*"`, whose `hooks` hold one entry with
    `type` `"command"`, `command` `"/usr/bin/factoryctl guard"`, `onFailure` `"block"`, and
    `timeout` a number of at least 10 (docs/guard-hook.md: well above the guard's 5 s);
  - `allowManagedHooksOnly` is `true`;
  - `autoMemoryEnabled` is `false`;
  - `syncClaudeAiPlugins` is `false`;
  - `disableClaudeAiConnectors` is `true`;
  - `env.DISABLE_AUTOUPDATER` is `"1"`;
  - `allowManagedMcpServersOnly` is `true`, and every `allowedMcpServers[].serverName` is in
    `MCP_READ_SERVERS`;
  - `enabledPlugins` is not checked (ruling R5).

- [ ] **Step 1: Write the failing tests** in `tests/doctor_service.rs`. Use a temporary root with
  units rendered by `render_socket` and `render_service` for the fixture config, and a fake
  `Runner` scripted per argv.
  - `units_pass`, `units_differ_names_line`: one changed `PATH=` line is named with its line
    number.
  - `unit_is_link_fails` (Review Focus 3): the link is named, never read.
  - `unit_credential_ids_parses`: the text with `LoadCredential=claude-token:/etc/…` and
    `LoadCredential=ssh-github-x:/etc/…/ssh/github-x` gives `["claude-token","ssh-github-x"]`.
  - `credentials_missing_ssh_fails`.
  - `socket_mode_0666_fails`, `socket_not_enabled_fails`: the runner answers `disabled`.
  - `template_writable_fails`.
  - `credentials_folder_0755_fails`, `credentials_folder_adds_needs_root`: the report's
    `needs_root_names()` holds `"credential files"`.
  - `tool_group_writable_fails`.
  - `claude_old_fails`: `2.1.200` fails, `2.1.330` passes, `2.1.400` warns.
    `compare_versions("2.1.10","2.1.9")` is `Greater`.
  - `managed_settings_good_passes`: the fixture is exactly docs/guard-hook.md's JSON plus the
    other keys above.
  - One test per value that fails on its own: `managed_no_onfailure_fails`,
    `managed_timeout_5_fails`, `managed_other_command_fails`, `managed_hooks_only_missing_fails`,
    `managed_memory_on_fails`, `managed_mcp_unlisted_server_fails` (`"slack"`),
    `managed_autoupdater_missing_fails`.
  - `managed_not_json_fails`, `managed_too_big_fails`.
  - `gitconfig_without_bare_setting_fails`: the runner prints nothing and exits 1.
- [ ] **Step 2: Run them; they fail.**
- [ ] **Step 3: Implement `probe.rs` and `service.rs`,** and call `service::driver_rows` second in
  the driver half.
- [ ] **Step 4: Run every check;** all pass.
- [ ] **Step 5: Commit** with the message `doctor: the session service, the template, the tools
  and the managed settings`.

---

### Task 6: GitHub beyond `run`'s checks

**Files:**
- Create: `src/doctor/github.rs`
- Test: `tests/doctor_github.rs`

**Interfaces:**
- Consumes: `Gh`, `github::get_all`, `github::parse_time`, `Report`, `BuildConfig`; the content
  repositories are `cfg.content_repositories[i].0` (`owner/name`).
- Produces: `pub fn driver_rows(gh: &dyn Gh, cfg: &BuildConfig, now: OffsetDateTime, r: &mut
  Report)`, writing these rows. A GitHub read error is a `✗` naming the call and the HTTP status.

| Name | Call | Passes when; otherwise |
|---|---|---|
| `approving reviews` (warning) | `GET repos/{r}/rules/branches/{b}` for the base and the integration branch | no `pull_request` rule has `parameters.required_approving_review_count` above 0; otherwise `the driver's merge would wait forever for a review` |
| `secrets` | `GET repos/{r}/actions/secrets`, for the repository and each content repository | `total_count` is 0; otherwise `move them into environments limited to <base>` |
| `environments` | `GET repos/{r}/environments`; for each, `GET repos/{r}/environments/{e}/secrets` and, when it has any, its `deployment_branch_policy`, and `GET repos/{r}/environments/{e}/deployment-branch-policies` | every environment with secrets has `custom_branch_policies: true` and its policies are exactly one, named `base_branch` (ruling R7) |
| `interaction limits` (warning) | `GET repos/{r}/interaction-limits` | `limit` is `collaborators_only` and `expires_at` is more than 30 days after `now`; the warning gives the date |
| `workflow permissions` (warning) | `GET repos/{r}/actions/permissions/workflow` | `default_workflow_permissions` is `read` |
| `checks: write` (warning) | `GET repos/{r}/contents/.github/workflows?ref={base}`, then each `.yml`/`.yaml` file's `content` (base64) | no file holds `checks: write` or `write-all` (a whitespace-tolerant text match; not a YAML parse); otherwise names the files |
| `integration branch` (warning) | `GET repos/{r}/branches/{integration}` | 200; a 404 is `run will create it from <base>` |
| `labels` (warning) | `get_all(repos/{r}/labels)` | the four labels exist, compared ignoring case; otherwise `run will create <names>` |

  Paths are built with `github::enc` for each branch and environment name, as `repo_checks` does.

- [ ] **Step 1: Write the failing tests** in `tests/doctor_github.rs` with `FakeGh` (scripted per
  path):
  - one passing and one failing row for each name in the table;
  - `environment_secret_on_any_branch_fails`;
  - `environment_without_secrets_passes` (no policy needed);
  - `interaction_limits_expiring_warns` (`expires_at` 10 days ahead);
  - `interaction_limits_none_warns` (`{}`);
  - `workflow_checks_write_names_file` (`ci.yml`, base64 of `permissions:\n  checks:  write\n`);
  - `branch_404_warns_not_fails`;
  - `read_error_fails_naming_call`: a 500 on `actions/secrets` gives `✗ secrets:` with `HTTP 500`;
  - `only_get_calls`: no method other than `GET`.
- [ ] **Step 2: Run them; they fail.**
- [ ] **Step 3: Implement,** and call `github::driver_rows` after the shared `run` checks, with
  `GhCli`.
- [ ] **Step 4: Run every check;** all pass.
- [ ] **Step 5: Commit** with the message `doctor: GitHub's secrets, environments, interaction
  limits and workflow permissions`.

---

### Task 7: The root half's rows

**Files:**
- Create: `src/doctor/root.rs`
- Test: `tests/doctor_root.rs`

**Interfaces:**
- Consumes: `Sys`, `Users`, `Runner`, `Report`, `probe::unit_credential_ids`,
  `fingerprint::{collect_tree, content_hash, sha256_hex}`, `BuildConfig::credentials_dir`,
  `BuildConfig::template_dir`.
- Produces: `pub fn root_rows(sys: &Sys, cfg: &BuildConfig, r: &mut Report)`, writing these rows
  (fail unless marked warning). The commands are run through `sys.runner`.

| Name | Passes when |
|---|---|
| `passwords` | in `/etc/shadow` (regular, root's, mode `0640` or tighter, read once, at most 4 MiB), each user's password field starts with `!` or `*` (no password can match) |
| `sudo` | `/usr/bin/sudo -n -l -U <user>`, for each user, exits 0 or 1 and its output holds `is not allowed to run sudo`. Output that says neither is `✗ sudo: cannot tell whether <user> can use sudo: <first line>`. The wording is *to verify* against Ubuntu 26.04's sudo, which may be `sudo-rs` (Task 9's container row pins it) |
| `cloud-init sudo rule` (warning) | `/etc/sudoers.d/90-cloud-init-users` does not exist |
| `ssh` (warning) | `/usr/sbin/sshd -T` holds `authenticationmethods publickey,keyboard-interactive`. For each of the two users, `/usr/sbin/sshd -T -C user=<u>,addr=127.0.0.1,host=localhost` holds `authorizedkeysfile /etc/ssh/authorized_keys/%u`, and `/etc/ssh/authorized_keys/<u>`, if present, is root's. The `allowusers` line names the user only as `<u>@127.0.0.1` or `<u>@localhost`. No `sshd`: `! ssh: sshd is not installed` |
| `credential files` | each id from the installed service (`unit_credential_ids`): `/etc/factoryctl/credentials/<build>/<id's file>` (`ssh-<a>` → `ssh/<a>`) is a regular file, not a link, root's, mode `0600`, and not empty. `ssh/` is a folder, root's, `0700`. The folder holds no other entry (names only, as a warning) |
| `claude token age` (warning) | `claude-token`'s modification time is less than `TOKEN_WARN_DAYS = 330` days before `now` (ruling R8). The warning gives the date and `renew it with claude setup-token` |
| `signing key` | `/usr/bin/gpg --batch --no-tty --homedir <new root-only temporary folder> --with-colons --show-keys <signing-key file>` lists a `pub` record. Its expiry field (field 7, seconds since 1970) is empty or after `now`, else `✗`; within 30 days, `!` |
| `cron and at` | for the build user: cron is denied when `/etc/cron.allow` exists without the user, or does not exist and `/etc/cron.deny` lists the user. `at` is denied when `/etc/at.allow` exists without the user, or does not exist and either `/etc/at.deny` lists the user or neither file exists. A command not installed (`/usr/bin/crontab`, `/usr/bin/at`) counts as denied. The fix names the file and line to add (`echo <builder> | sudo tee -a /etc/cron.deny`). The rules are *to verify* against the cron and `at` Ubuntu 26.04 ships (Task 9) |
| `real home` (warning, ruling R3) | for each of `.claude.json`, `.gitconfig`, `.claude`, `.config/git`, `.config/gh` and `.ssh/config` in the build user's real home: when it exists there, it must exist in the template and hash the same. A folder is hashed with `content_hash(collect_tree(_))`; a file is opened with `O_NOFOLLOW` (a link is named as `a link`, never followed), at most `fingerprint::MAX_FILE`, and hashed with `sha256_hex`. The warning names the items that differ, and why it matters: `an interactive login as <builder> sees them; no session does` |

  The gpg folder is made with `tempfile::Builder` under `/root`'s temporary directory, mode
  `0700`, and removed after.

- [ ] **Step 1: Write the failing tests** in `tests/doctor_root.rs`, with a temporary root, a
  scripted `Runner` and `FakeUsers`:
  - `passwords_locked_pass` (`!*` and `*`), `passwords_hash_fails` (`$y$…`): the line names the
    user and never prints the hash.
  - `sudo_not_allowed_passes`, `sudo_allowed_fails` (`User factory may run the following
    commands`), `sudo_unrecognised_fails_cannot_tell`.
  - `ssh_missing_warns`, `ssh_allowusers_any_host_warns`.
  - `credential_file_0644_fails`, `credential_link_fails` (Review Focus 3: the link's target is
    not in the output), `credential_extra_entry_warns`.
  - `credential_content_never_printed`: the token file holds `sk-ant-oat01-SECRET`, and no line
    contains `SECRET`.
  - `token_old_warns`: modification time 340 days back.
  - `signing_expired_fails`, `signing_expiring_warns`, `signing_no_expiry_passes`: the runner
    returns `--with-colons` records.
  - `cron_allowed_fails`, `cron_denied_by_deny_passes`, `cron_allow_without_user_passes`.
  - `at_neither_file_passes`, `at_deny_without_user_fails`.
  - `real_home_differs_warns`, `real_home_same_passes`, `real_home_missing_passes`.
  - `real_home_link_not_followed` (Review Focus 3): `.claude.json` is a link to a file holding
    `SECRET`, and the line says `a link`, without `SECRET`.
- [ ] **Step 2: Run them; they fail.**
- [ ] **Step 3: Implement `root_rows`.**
- [ ] **Step 4: Run every check;** all pass.
- [ ] **Step 5: Commit** with the message `doctor: the root half's checks`.

---

### Task 8: Running as root: the root half, then the driver half as the driver user

**Files:**
- Create: `src/doctor/drop.rs`
- Modify: `src/doctor/mod.rs`
- Test: `tests/doctor_drop.rs`

**Interfaces:**
- Consumes: `root::root_rows`, `Users`, `UserInfo`, `Report`.
- Produces, in `src/doctor/drop.rs`:
  ```rust
  /// The child that runs the driver half: `<exe> --color <when> doctor <build> --after-root`,
  /// with the environment cleared and set to HOME=<driver home>, USER and LOGNAME=<driver>,
  /// PATH=/usr/local/bin:/usr/bin, LANG=C.UTF-8; current folder the driver's home; stdin
  /// /dev/null; stdout and stderr inherited. The privilege drop is installed by `drop_to`.
  pub fn driver_command(exe: &Path, build: &str, color: &str, driver: &UserInfo) -> Command;
  /// Installs, through `pre_exec`, in this order: setgroups(groups), setgid(gid),
  /// setuid(uid); then a check that setuid(0) now fails, else the child exits 126 before exec.
  /// `groups` is computed by the caller before the fork (getgrouplist allocates).
  pub fn drop_to(cmd: &mut Command, driver: &UserInfo, groups: &[u32]);
  ```
  - `unsafe` appears only in `drop_to`'s `pre_exec`, with a `// SAFETY:` comment saying that the
    closure calls only async-signal-safe functions (`setgroups`, `setgid`, `setuid`, `_exit`) and
    allocates nothing.
  - `exe` is `std::env::current_exe()`, which must pass `check_tool` (root-owned up to `/`).
    Otherwise `✗ factoryctl binary: <why>` and no child.
- `doctor_main` as root:
  1. writes `factoryctl doctor <build>: the checks only root can make` as a heading;
  2. runs `root_rows`;
  3. looks up the driver user and its groups. When the user or the `factoryctl-drivers` group is
     missing: `✗ driver half: <why>; the driver user's checks were not run` (Review Focus 2);
  4. otherwise writes `factoryctl doctor <build>: the driver user's checks (as <driver>)`, and
     spawns `driver_command` with `drop_to`, waiting for it;
  5. the child's exit: 0 or 1 as it is, then the final code is 1 when either half failed. Any
     other code, or a signal: `✗ driver half: it ended with <code or signal>`.

  The headings go through `Report`, as plain lines with no mark.

- [ ] **Step 1: Write the failing tests** in `tests/doctor_drop.rs`:
  - `command_args`: `driver_command("/usr/bin/factoryctl", "m39", "never", &driver)`'s
    `get_args()` is exactly `["--color","never","doctor","m39","--after-root"]`.
  - `command_env_is_clean`: `get_envs()` holds exactly `HOME`, `USER`, `LOGNAME`, `PATH` and
    `LANG`, with the values above, and the environment is cleared (`env_clear` was called: a
    variable set in the test's process, `FACTORYCTL_TEST_LEAK=1`, does not reach a spawned
    `/usr/bin/env` run through the same builder with `drop_to` not applied).
  - `command_cwd_is_driver_home`.
  - `missing_driver_user_fails_without_spawning`: through a seam,
    `fn root_then_driver(sys, cfg, users, spawn: &dyn Fn(Command) -> io::Result<ExitStatus>, r)`.
    With `FakeUsers` lacking the driver, `spawn` is never called, a `✗ driver half:` line is
    written, and `failed()` is true.
  - `child_exit_1_fails_overall`, `child_signal_fails_naming_it`: `spawn` returns those statuses.
  - The real drop runs only under root, so it is in the container (Task 9).
- [ ] **Step 2: Run them; they fail.**
- [ ] **Step 3: Implement `drop.rs` and the root branch of `doctor_main`,** through
  `root_then_driver` with the real `spawn` (`cmd.status()`).
- [ ] **Step 4: Run every check;** all pass.
- [ ] **Step 5: Commit** with the message `doctor: run fully as root, the driver half as the
  driver user`.

---

### Task 9: The container rows

**Files:**
- Modify: `tests/container/run.sh`, `tests/container/README.md`, `reference/systemd-notes.md`
  (observed facts only, appended)

**Interfaces:**
- Consumes: the whole of `doctor`; the container's existing users (`<builder>`, `<driver>`),
  config, units and template.

Rows, each a `check "<id>. <text>"` in the file's existing style. Write the rows so that they hold
whether the network is reachable or not: the GitHub rows fail without it, which the rows allow.
- `D1. doctor as root drops to the driver user`: a temporary `[doctor] checks` entry runs `id -un`
  in the build user's side. The driver-half heading line reads `(as <driver>)`. `doctor` started
  by root shows the driver user's uid in `/proc/<pid>/status` (a row reading the child's `Uid:`
  line while it waits on the socket, or an env-printing hook). Choose one, and say which in the
  README.
- `D2. the driver half keeps factoryctl-drivers`: the doctor connection to the socket was accepted
  (its `session service` line is not `Permission denied`).
- `D3. doctor as root makes the root rows`: `✓ passwords`, the `sudo` line (either mark; record
  sudo's real wording in the notes), `✓ credential files`.
- `D4. doctor as the driver user prints the reminder line`: the output holds `checks need root (`
  and `sudo factoryctl doctor m39`.
- `D5. doctor as another user refuses`: run as the build user, it exits 1 with
  `doctor runs as the driver user`.
- `D6. doctor with an accept request pending does not connect`: after `accept config` (with no
  staged copy), `doctor` prints `an accept request is pending`, and the baseline file's
  modification time is unchanged.
- `D7. run after accept config does not spend the request at preflight` (ruling R1): `run
  foreground` with the stub `claude` reaches its first session, and the log holds
  `config_accepted`.
- `D8. cron and at as shipped`: record what Ubuntu 26.04's cron and `at` ship
  (`/etc/cron.allow|deny`, `/etc/at.allow|deny`, which packages) in `reference/systemd-notes.md`,
  and that `doctor`'s `cron and at` line matches it.
- `D9. a credential file with mode 0644 fails the root half`, then is restored.

- [ ] **Step 1: Add the rows,** and run `tests/container/run.sh`. Every row passes, the existing
  118 included. Record the count.
- [ ] **Step 2: Fix forward** whatever a row finds, each fix with its unit-test row in the task
  that owns the code, then re-run the whole script.
- [ ] **Step 3: Append the observed facts** (sudo's wording, cron and `at`'s files, the child's uid
  and groups) to `reference/systemd-notes.md`, each with the versions it was seen with.
- [ ] **Step 4: Commit** with the message `container: doctor as root, as the driver user and as
  others; the pending request`.

---

### Task 10: `info`

**Files:**
- Create: `src/commands/info.rs`
- Modify: `src/commands/mod.rs`, `src/cli.rs`, `src/main.rs`
- Test: `tests/info.rs`

**Interfaces:**
- Consumes: `doctor::probe::{tool_version, claude_version, unit_enabled, unit_credential_ids}`,
  `doctor::sys::Sys`, `config::load_all`, `commands::version`.
- Produces: `pub fn run(sys: &Sys, build: Option<&str>, json: bool, out: &mut dyn Write) ->
  Result<(), String>`, and `Command::Info { build: Option<String>, #[arg(long)] json: bool }`.

  The text report has one `<label>: <value>` line per fact, grouped under the headings
  `factoryctl`, `tools`, `where things are` and (with a build) `build <name>`. `--json` is one
  object with the same facts:

  ```json
  {"factoryctl": {"version", "commit", "date", "rust", "path", "root_owned"},
   "tools": {"claude"|"gh"|"git"|"systemd": {"path", "version"}},
   "where": {"config_dir", "builds": [..], "managed_settings": {"path", "guard_hook"},
             "user": {"name", "runtime_dir"}},
   "build": {"name", "checkout", "worktrees", "base_branch", "integration_branch",
             "socket", "service", "socket_enabled", "state"}}
  ```

  - **Something that cannot be read** is the string `not readable as <user>` in the text and in
    JSON, and never fails the command.
  - **Exit 0** unless the build named does not exist or its config cannot be loaded, which is
    exit 1.
  - **`rust`** is the compiler version recorded at build time: add `FACTORYCTL_RUSTC` in `build.rs`
    beside `FACTORYCTL_COMMIT`, from `rustc --version`'s second word, else `unknown`.
  - **`guard_hook`** is whether the managed settings hold the guard's hook entry (Task 5's rule),
    as `true`, `false` or `not readable as <user>`.
- [ ] **Step 1: Write the failing tests** in `tests/info.rs` (temporary root, scripted runner):
  - `text_lists_tools`: `claude: /usr/local/bin/claude 2.1.330`, as the line.
  - `json_shape`: the keys above, and parsing succeeds.
  - `unreadable_is_noted`: the managed settings with mode `0000` (as the test's uid) give
    `not readable as <user>`.
  - `with_build_names_units`: `factoryctl-session-m39.socket` and
    `factoryctl-session-m39@.service`.
  - `unknown_build_exits_1`.
  - `no_network`: `FakeGh` is not passed at all (the signature has no `Gh`).
- [ ] **Step 2: Run them; they fail.**
- [ ] **Step 3: Implement,** and wire `info` in `main.rs` with `SystemUsers`, `SystemRunner`, and
  `Sys { root: "/", owner: 0, .. }`.
- [ ] **Step 4: Add a CLI row** to `tests/cli.rs`: `factoryctl info --json` runs.
- [ ] **Step 5: Run every check;** all pass.
- [ ] **Step 6: Commit** with the message `info: what is installed and where`.

---

### Task 11: The docs and the carried notes

**Files:**
- Modify: `docs/04-commands.md` (`doctor`, `info`, the command table's "Run as", check 5 of
  `run`); `docs/06-safety.md` (the pending-request rule, one line); `docs/07-build-server.md`
  (`doctor` as root in the accounts section); `docs/10-open-questions.md` (the *to verify* rows
  this plan settled or added); `TODO/2026-11-24-plan-4a-carried.md` (new); the earlier carried
  notes (tick what 4a did); `CLAUDE.md` (plan 4 is three plans: 4a, 4b, 4c).

- [ ] **Step 1: Write the Decisions and rulings R1–R9 into the docs,** each as **Decided** (owner,
  2026-11-24) or **Decided (plan 4a build)**:
  - docs/04's `doctor` section: who runs it, the two halves, the reminder line, the line format and
    marks, the pending-request refusal, and the table's rows as built, with the names used;
  - docs/04's `run` check 5: the skip while a request is pending;
  - docs/04's `info`: the JSON keys.
- [ ] **Step 2: Write `TODO/2026-11-24-plan-4a-carried.md`,** for 4b, 4c and later:
  - (4b) `enabledPlugins` asked by `init` and checked by `doctor` (R5);
  - (later) the session token's "cannot read interaction limits or secrets" rows on the build
    user's side (R6);
  - (4b) the credentials folder at `0710 root:factoryctl-drivers` stays an option (decision 3,
    pointing at its note in the 3c file);
  - anything the container rows found and left.
- [ ] **Step 3: Tick the items 4a did** in the carried notes:
  - 3c: the `doctor` items, and the pending request;
  - 3b: the session service and baseline items;
  - 3a: `hidepid`, lingering, `/run/user`, the state modes, `info`;
  - 2: approving reviews, `/usr` and `/opt`, the token owner, `info`, `checks: write`;
  - 1: `allowedMcpServers`, `safe.bareRepository`, the hook entry's check.

  Each tick says "(plan 4a)". Items left for `init` and `setup` stay open, with their plan (4b or
  4c) named.
- [ ] **Step 4: Update CLAUDE.md.** In the status line and the table, plan 4 becomes rows 4a
  (`doctor`, `info`), 4b (`init`) and 4c (`setup`); 4a says "built, not merged" until the merge.
- [ ] **Step 5: Run every check,** and also `grep -n '.\{101,\}'` over the changed Markdown:
  wrap any prose line over 100 columns the edit made.
- [ ] **Step 6: Commit** with the message `docs: doctor and info as built; plan 4 in three; the
  carried notes`.
