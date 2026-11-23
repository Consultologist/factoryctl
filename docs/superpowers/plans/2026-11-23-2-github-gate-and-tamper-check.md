# factoryctl plan 2: the GitHub client, the gate and the tamper check — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The library the driver (plan 3) calls to decide, against GitHub, whether an area's pull request may merge (the gate, docs/06 layer 3), whether an area is really built, whether the repository's rulesets and hash algorithm are as required (layer 2), and whether a checkout's protected files are exactly GitHub's (the tamper check, layer 6).

**Architecture:** A `github` module wraps `gh api` (REST only) behind a small `Gh` trait, with a scripted `FakeGh` for tests, so every GitHub-facing rule is table-tested without the network. Each rule is split into a pure decision over facts (`gate::decide`, `tamper::compare`) and a thin gatherer that reads the facts through `Gh` and the file system. Nothing here is wired to a command yet: plan 3's `run` calls it. Plan 1's `config` and `protected` are the only inputs from earlier work.

**Tech Stack:** Rust 1.100 (edition 2024; `rust-version` stays 1.99); new dependencies `sha1 = "0.10"` (git blob hashes) and `time = { version = "0.3", features = ["parsing", "formatting", "macros"] }` (GitHub timestamps); existing `serde_json`, `thiserror`, `regex`; dev `tempfile`.

**Spec:** `docs/06-safety.md` layers 2 (rulesets), 3 (the gate, "built is checked, not trusted") and 6 (the tamper check: "the repository's protected paths: the driver, against GitHub"); `docs/05-configuration.md` `[gate]`, `[labels]`, `[areas]`; `docs/04-commands.md` `run` start-up checks 9-10; `reference/github-notes.md` (the calls, the tested limits); `reference/m39/run-areas.sh` `gate()` and `area_issue()`/`area_pr()` (the M39 parity baseline).

**This is plan 2 of 5.** Plan 1 (the foundation and the guard) is merged. Left to plan 3 on purpose: creating the labels and the integration branch, labelling and commenting after a merge, and calling all of this from `run`. Then: 3 the driver, the session service and the build commands; 4 `init`, `doctor`, `setup`; 5 the `.deb` and the apt repository.

## Global Constraints

- **The gate never merges on doubt.** Any GitHub error, unreadable or incomplete answer, or rule not positively met → no merge. Only `gate::decide` returning `Merge` leads to a merge call, and that call always carries `sha=<the head SHA that was checked>`.
- **REST only, through `gh api`**; never `gh pr …`, `gh issue …` or any GraphQL (they fail on repositories with Projects classic data: `reference/github-notes.md`). factoryctl never reads, stores or passes a token: `gh` uses the calling user's own login.
- **No `gh api --slurp`** (gh 2.46 on the laptop predates it; the server's version is unknown): paginate with `per_page=100&page=N` until a page is shorter than 100, at most 100 pages, then error.
- Gate rules and outcomes exactly as docs/06 layer 3: "another session" = `NotYet`, "stop: the owner is needed" = `NeedsOwner`, "(keeps waiting)" = wait.
- **Required checks must conclude `success`** (not `skipped`, not `neutral`); other checks may conclude any of `accepted_conclusions`; an empty `required_checks` never passes (config validation already refuses it).
- **The tamper check trusts nothing in the checkout's `.git`**: no git command, no git config, no `origin/…`; it hashes files on disk and compares with GitHub's tree. A truncated tree or an unreadable file fails the check.
- Merge method from `[gate] merge_method`; check wait from `[gate] check_minutes`; poll interval 60 seconds (M39's).
- No `unwrap`/`expect` on anything from outside the process (GitHub answers, files on disk).
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` (and with `--features panic-test`), `cargo test`, `cargo test --features panic-test` pass before every commit.
- Commits: small, by concern, subject `Area: what it does` (`GitHub: …`, `Gate: …`, `Tamper: …`), signed with the owner's key, **no AI attribution**.
- Public-safe: tests use `owner/repo`, `m39`, placeholders; no real account names, tokens or addresses.

## Review Focus

1. **A required check that failed and was re-run successfully** (two runs of `test` on the head, the newer `success`) → merges: the latest run of each check name counts (Task 3, `rerun_counts_latest`).
2. **A GitHub error in the middle of the gate** (a 403 rate limit, a 502, unparseable JSON) → `NotYet` with the error as the reason, no merge call (Task 4, `api_error_never_merges`).
3. **The head moved between reading the facts and merging** (GitHub answers 409 to `sha=`) → `NotYet`, and no second merge attempt (Task 4, `head_moved_is_not_yet`).
4. **More than 100 files or check runs** → every page is read; a file list still shorter than `changed_files` → `NeedsOwner` (Task 1, `pages_until_short`; Task 3 row `short_file_list`).
5. **A protected file deleted from the checkout, or replaced by a symlink** → the tamper check fails naming it (Task 8, `missing_file_fails`, `symlink_compared_as_link`).

---

## File Structure

```text
src/
├── github/
│   ├── mod.rs         # the Gh trait, GhError, Method; get_all() pagination; parse_time()
│   ├── cli.rs         # GhCli: the Gh trait over `gh api` (the only code that runs gh)
│   ├── fake.rs        # FakeGh: scripted responses and a call log, for tests
│   └── area.rs        # find the area issue, the area PR, a PR's detail, files, check runs, comments
├── gate/
│   ├── mod.rs         # GateFacts, GateStep, decide(): the pure rules of docs/06 layer 3
│   ├── run.rs         # run_gate(): gather facts, wait for checks (Clock), merge with sha=
│   └── built.rs       # is_built(): the built label confirmed by a merged PR
├── repo_checks.rs     # rulesets on base and integration branches, the tag ruleset, hash algorithm
└── tamper/
    ├── mod.rs         # compare(): GitHub's tree entries vs files on disk, per protected path
    ├── tree.rs        # fetch the branch's tree (truncated → error)
    └── disk.rs        # walk a checkout under the protected paths; git blob hashes, modes, symlinks
tests/
├── github.rs          # pagination, GhCli argument building, error parsing, area lookups
├── gate_decide.rs     # the gate's table: every docs/06 layer 3 row
├── gate_run.rs        # the gate through FakeGh and a fake clock
├── built.rs           # built label with and without a merged PR
├── repo_checks.rs     # ruleset and hash-algorithm tables
└── tamper.rs          # temp checkouts vs scripted trees
```

---

### Task 1: The `Gh` trait, `GhCli` and `FakeGh`

**Files:**
- Create: `src/github/mod.rs`, `src/github/cli.rs`, `src/github/fake.rs`
- Modify: `src/lib.rs` (`pub mod github;`), `Cargo.toml` (add `time`)
- Test: `tests/github.rs`

**Interfaces:**
- Produces:
  - `pub enum Method { Get, Post, Put, Patch, Delete }`
  - `#[derive(Debug, thiserror::Error)] pub struct GhError { pub status: Option<u16>, pub message: String }` (`Display`: `GitHub: <message> (HTTP <status>)` or without the status).
  - `pub trait Gh { fn call(&self, method: Method, path: &str, fields: &[(&str, &str)]) -> Result<serde_json::Value, GhError>; }` — `path` is relative (`repos/owner/repo/pulls/5`, may carry a query string); `fields` are string fields (`-f`).
  - `pub struct GhCli;` implementing `Gh` by running `gh api --method <M> <path> -f k=v …` (no other flags; `gh` from `PATH`), parsing stdout as JSON (empty stdout → `Value::Null`); on a non-zero exit, `GhError { status: <the NNN in "(HTTP NNN)" on stderr, if any>, message: <stdout's JSON "message" if any, else the first stderr line> }`; output that is not JSON → `GhError { status: None, message: "unparseable answer: …" }`.
  - `pub fn gh_cli_args(method: Method, path: &str, fields: &[(&str, &str)]) -> Vec<String>` (used by `GhCli`, tested directly; no process is spawned in tests).
  - `pub struct FakeGh` with `pub fn new() -> FakeGh`, `pub fn on(&mut self, method: Method, path: &str, answer: Result<Value, GhError>) -> &mut Self` (a path may be scripted several times; answers are served in order and the last one repeats), `pub fn calls(&self) -> Vec<(Method, String, Vec<(String, String)>)>`; an unscripted call → `GhError { status: Some(404), message: "FakeGh: no answer for <M> <path>" }`.
  - `pub fn get_all(gh: &dyn Gh, path: &str, key: Option<&str>) -> Result<Vec<Value>, GhError>` — adds `per_page=100&page=N` (with `?` or `&` as the path needs), takes the array itself (`key: None`) or the array under `key` (`Some("check_runs")`), stops at a page shorter than 100, errors after 100 pages or on a page that is not the expected shape.
  - `pub fn parse_time(s: &str) -> Result<time::OffsetDateTime, GhError>` (RFC 3339, as GitHub gives `2026-11-20T07:30:00Z`).

- [ ] **Step 1: Write the failing tests** in `tests/github.rs`: `args_for_get` (`gh_cli_args(Get, "repos/o/r", &[])` == `["api", "--method", "GET", "repos/o/r"]`); `args_for_put_with_fields` (`["api", "--method", "PUT", "repos/o/r/pulls/5/merge", "-f", "merge_method=merge", "-f", "sha=abc"]`); `status_from_stderr` (a helper `parse_failure(stdout, stderr) -> GhError` on stderr `gh: Head branch was modified. (HTTP 409)` → status 409); `message_from_json` (stdout `{"message":"Not Found"}` → message `Not Found`); `pages_until_short` (FakeGh scripts page 1 with 100 items and page 2 with 3 → 103 items, two calls with `page=1` and `page=2`); `pages_under_key` (`check_runs`); `too_many_pages_errors` (101 full pages → Err); `fake_unscripted_is_404`; `fake_repeats_last`; `parse_time_rfc3339`.
- [ ] **Step 2: Run** `cargo test --test github` — Expected: FAIL (module missing).
- [ ] **Step 3: Implement** `src/github/{mod,cli,fake}.rs` as specified.
- [ ] **Step 4: Run** `cargo test --test github` — Expected: PASS; then the full checks.
- [ ] **Step 5: Commit** — `git commit -m "GitHub: the Gh trait over gh api, a scripted fake, and pagination"`.

---

### Task 2: Area lookups

**Files:**
- Create: `src/github/area.rs`
- Test: `tests/github.rs` (add)

**Interfaces:**
- Consumes: `Gh`, `get_all`, `parse_time` (Task 1); `BuildConfig` (`repository`, `integration_branch`, `areas.branch` / `issue_title_prefix` with `{area}`, `labels`).
- Produces (all `pub`, in `factoryctl::github::area`):
  - `struct AreaIssue { number: u64, labels: Vec<String> }`; `fn area_issue(gh, cfg, area: &str) -> Result<Option<AreaIssue>, GhError>` — `GET repos/<repo>/issues?labels=<labels.area>&state=all` (all pages), skipping entries with `pull_request`, title starting with `issue_title_prefix` with `{area}` filled; the lowest number wins if several match (M39 took the first; make it deterministic).
  - `struct PrRef { number: u64 }`; `fn area_pr(gh, cfg, area) -> Result<Option<PrRef>, GhError>` — `GET repos/<repo>/pulls?state=open&base=<integration>&head=<owner of repo>:<area branch>`; more than one → `GhError` ("several open PRs for <branch>").
  - `struct PrDetail { number: u64, draft: bool, head_sha: String, labels: Vec<String>, changed_files: u64, base: String, head_ref: String }`; `fn pr_detail(gh, cfg, number) -> Result<PrDetail, GhError>` — `GET repos/<repo>/pulls/<n>`; a missing field → `GhError`.
  - `struct PrFile { filename: String, previous_filename: Option<String> }`; `fn pr_files(gh, cfg, number) -> Result<Vec<PrFile>, GhError>` (all pages).
  - `struct CheckRun { id: u64, name: String, status: String, conclusion: Option<String> }`; `fn check_runs(gh, cfg, sha) -> Result<Vec<CheckRun>, GhError>` — `GET repos/<repo>/commits/<sha>/check-runs` (all pages under `check_runs`).
  - `fn owner_comment_since(gh, cfg, issue: u64, since: OffsetDateTime) -> Result<bool, GhError>` — `GET repos/<repo>/issues/<n>/comments` (all pages; also `since=` in the query); true if any comment by `user.login == gate.owner` (case-insensitive) has `updated_at` later than `since` (an edited ruling counts).
  - `fn merged_area_pr(gh, cfg, area) -> Result<Option<u64>, GhError>` — `GET repos/<repo>/pulls?state=closed&base=<integration>&head=<owner>:<branch>`; the number of one with `merged_at` set.

- [ ] **Step 1: Write the failing tests** (FakeGh answers shaped like GitHub's, minimal fields): `issue_found_by_prefix` (an entry with `pull_request` and one with another prefix are skipped); `no_issue_is_none`; `two_matching_issues_lowest_wins`; `pr_found`; `two_open_prs_is_error`; `pr_detail_missing_field_is_error`; `files_with_renames` (`previous_filename` kept); `check_runs_all_pages`; `owner_comment_newer` (owner comment updated after `since` → true; another user's → false; owner's older → false; `OWNER` vs `owner` → true); `merged_pr_found` (closed but not merged → None).
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement.** **Step 4: Run** — PASS; full checks.
- [ ] **Step 5: Commit** — `git commit -m "GitHub: find an area's issue, pull request, files, check runs and the owner's comments"`.

---

### Task 3: The gate's rules (pure)

**Files:**
- Create: `src/gate/mod.rs`
- Modify: `src/lib.rs` (`pub mod gate;`)
- Test: `tests/gate_decide.rs`

**Interfaces:**
- Consumes: `PrDetail`, `PrFile`, `CheckRun` (Task 2); `Protected` (plan 1, `matches(&str) -> Option<&Pattern>`); `Gate` config.
- Produces:
  - `pub struct GateFacts { pub pr: Option<PrDetail>, pub files: Vec<PrFile>, pub runs: Vec<CheckRun>, pub newer_owner_comment: bool }`
  - `pub enum GateStep { Merge { pr: u64, sha: String }, WaitForChecks(String), NotYet(String), NeedsOwner(String) }`
  - `pub fn decide(facts: &GateFacts, gate: &Gate, labels: &Labels, protected: &Protected) -> GateStep`

Rules in this order (the first that applies decides; reasons name the PR, e.g. `PR #12 is still a draft`):
1. no PR → `NotYet("no open PR")`; 2. draft → `NotYet`; 3. labelled `labels.needs_decision` → `NeedsOwner`; 4. `files.len() as u64 < pr.changed_files` → `NeedsOwner("PR #n lists k of m files")`; 5. any `filename` or `previous_filename` matched by `protected` → `NeedsOwner` naming the paths; 6. no runs, or any latest-per-name run not `completed`, or a required check absent → `WaitForChecks(reason)`; 7. a required check's latest run not `success` → `NotYet`; 8. another check's latest run conclusion not in `accepted_conclusions` → `NotYet`; 9. `newer_owner_comment` → `NotYet("a ruling was posted after the session started")`; 10. else `Merge { pr, sha: pr.head_sha }`.
"Latest per name" = the run with the highest `id` for each `name` (ruling: a re-run replaces an earlier failure; M39 counted every run).

- [ ] **Step 1: Write the failing test** `tests/gate_decide.rs`: a table of named rows covering every rule and the docs/06 table: `no_pr`, `draft`, `needs_decision_label`, `short_file_list`, `protected_file`, `renamed_from_protected` (`previous_filename: .github/x`), `renamed_to_protected`, `no_runs_waits`, `pending_waits`, `required_absent_waits`, `required_skipped_not_yet`, `required_neutral_not_yet`, `required_failure_not_yet`, `other_skipped_merges`, `other_failure_not_yet`, `rerun_counts_latest` (two `test` runs: id 1 failure, id 2 success → Merge), `rerun_newer_failure` (id 1 success, id 2 failure → NotYet), `newer_ruling_not_yet`, `all_good_merges` (sha = head_sha), `order_draft_before_label` (a draft with the label → NotYet: rule 2 first, as M39). Each row asserts the variant and a reason substring.
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement** `decide`. **Step 4: Run** — PASS; full checks.
- [ ] **Step 5: Commit** — `git commit -m "Gate: the rules of docs/06 layer 3 as a pure decision"`.

---

### Task 4: Running the gate

**Files:**
- Create: `src/gate/run.rs`
- Test: `tests/gate_run.rs`

**Interfaces:**
- Consumes: Tasks 1-3.
- Produces:
  - `pub trait Clock { fn now(&self) -> time::OffsetDateTime; fn sleep(&self, d: std::time::Duration); }`; `pub struct SystemClock;`; tests use a fake clock whose `sleep` advances `now`.
  - `pub enum GateOutcome { Merged { pr: u64, sha: String }, NotYet(String), NeedsOwner(String) }`
  - `pub fn run_gate(gh: &dyn Gh, clock: &dyn Clock, cfg: &BuildConfig, protected: &Protected, area: &str, issue: u64, session_started: time::OffsetDateTime) -> GateOutcome`

Behaviour: find the PR; read its detail, files and the head's check runs, and whether the owner commented on `issue` since `session_started`; `decide`. On `WaitForChecks`, sleep 60 s and re-read the check runs (and the PR detail: a moved head SHA restarts the facts) until `check_minutes` have passed since the first read → `NotYet("checks on PR #n did not finish in <m>m")`. On `Merge`, call `PUT repos/<repo>/pulls/<n>/merge` with `merge_method` and `sha`; success → `Merged`; any error → `NotYet("merging PR #n failed: <error>")`, never a second attempt. Any `GhError` while gathering → `NotYet("<what was being read>: <error>")`.

- [ ] **Step 1: Write the failing tests** with FakeGh and the fake clock: `merges_with_sha` (the merge call's fields are exactly `merge_method=merge` and `sha=<head>`); `waits_then_merges` (pending on the first read, completed after one sleep; one `sleep(60s)`); `wait_times_out` (always pending, `check_minutes = 3` → NotYet after 3 sleeps, no merge call); `head_moved_restarts` (detail's head changes between reads → check runs read for the new SHA); `api_error_never_merges` (files call answers 502 → NotYet, no PUT in `calls()`); `head_moved_is_not_yet` (PUT answers 409 → NotYet, exactly one PUT); `needs_owner_passes_through`; `uses_merge_method` (`squash`).
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement.** **Step 4: Run** — PASS; full checks.
- [ ] **Step 5: Commit** — `git commit -m "Gate: gather the facts, wait for the checks, merge exactly the checked head"`.

---

### Task 5: "Built" is checked, not trusted

**Files:**
- Create: `src/gate/built.rs`
- Test: `tests/built.rs`

**Interfaces:**
- Consumes: `AreaIssue`, `merged_area_pr` (Task 2).
- Produces: `pub enum Built { Yes { pr: u64 }, No, LabelWithoutMerge }`; `pub fn is_built(gh: &dyn Gh, cfg: &BuildConfig, area: &str, issue: &AreaIssue) -> Result<Built, GhError>` — not labelled `labels.built` → `No`; labelled and a merged area PR exists → `Yes`; labelled without one → `LabelWithoutMerge` (the driver stops, exit 3, docs/06).

- [ ] **Step 1: Write the failing tests**: `not_labelled_is_no`, `labelled_and_merged_is_yes`, `labelled_without_merge`, `closed_unmerged_pr_is_label_without_merge`, `error_propagates`.
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement.** **Step 4: Run** — PASS; full checks.
- [ ] **Step 5: Commit** — `git commit -m "Gate: an area is built only with a merged pull request behind its label"`.

---

### Task 6: Repository checks — rulesets and the hash algorithm

**Files:**
- Create: `src/repo_checks.rs`
- Modify: `src/lib.rs` (`pub mod repo_checks;`)
- Test: `tests/repo_checks.rs`

**Interfaces:**
- Consumes: `Gh`, `get_all` (Task 1); `BuildConfig` (`base_branch`, `integration_branch`, `gate.required_checks`).
- Produces:
  - `pub fn check_branch_rules(gh: &dyn Gh, cfg: &BuildConfig) -> Result<(), Vec<String>>` — for the base and the integration branch, `GET repos/<repo>/rules/branches/<b>` (all pages): the rule types must include `pull_request`, `required_status_checks`, `non_fast_forward` and `deletion`, and the `required_status_checks` rule's `parameters.required_status_checks[].context` must include every `gate.required_checks` entry; each missing item is one message naming the branch and what to add (as M39's: "main has no 'deletion' rule. Add …").
  - `pub fn check_tag_ruleset(gh: &dyn Gh, cfg: &BuildConfig) -> Result<(), Vec<String>>` — `GET repos/<repo>/rulesets` (all pages; `includes_parents=true`), then `GET repos/<repo>/rulesets/<id>` for each with `target == "tag"` and `enforcement == "active"`; passes if one such ruleset includes all tags (`conditions.ref_name.include` contains `~ALL`) and has rules `creation`, `update` and `deletion`.
  - `pub fn check_hash_algorithm(gh: &dyn Gh, cfg: &BuildConfig) -> Result<(), String>` — `GET repos/<repo>/hash-algorithm`, `hash_algorithm == "sha1"` or a message.
  - Any `GhError` in these → an `Err` message naming the call (fails closed).

- [ ] **Step 1: Write the failing tests**: `all_rules_pass`; a table of missing items (each of the four rule types on each branch; required check `test` absent from the contexts) → the message names branch and item; `rules_api_error_fails`; tag ruleset: `active_all_tags_passes`, `evaluate_mode_fails`, `branch_target_fails`, `only_some_tags_fails`, `missing_deletion_rule_fails`; hash: `sha1_passes`, `sha256_fails`, `hash_api_error_fails`.
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement.** **Step 4: Run** — PASS; full checks.
- [ ] **Step 5: Commit** — `git commit -m "Repository checks: branch and tag rulesets, and SHA-1 objects"`.

---

### Task 7: GitHub's tree for a branch

**Files:**
- Create: `src/tamper/mod.rs` (module declarations and the shared types), `src/tamper/tree.rs`
- Modify: `src/lib.rs` (`pub mod tamper;`), `Cargo.toml` (add `sha1`)
- Test: `tests/tamper.rs`

**Interfaces:**
- Consumes: `Gh` (Task 1).
- Produces:
  - `#[derive(Debug, Clone, PartialEq, Eq)] pub struct Entry { pub mode: String, pub sha: String }` (`mode` as git gives it: `100644`, `100755`, `120000`, `160000`).
  - `pub fn branch_tree(gh: &dyn Gh, repo: &str, branch: &str) -> Result<BTreeMap<String, Entry>, String>` — `GET repos/<repo>/branches/<branch>` for the head commit's tree SHA (`commit.commit.tree.sha`), then `GET repos/<repo>/git/trees/<tree>?recursive=1`; `truncated: true` → Err("GitHub's tree of <branch> is truncated"); keeps `type == "blob"` and `type == "commit"` (submodules) entries by path; any `GhError` or missing field → Err.

- [ ] **Step 1: Write the failing tests**: `tree_blobs_by_path` (trees skipped, blobs and a submodule kept with mode and sha); `truncated_tree_fails`; `branch_missing_fails` (404); `malformed_tree_fails`.
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement.** **Step 4: Run** — PASS; full checks.
- [ ] **Step 5: Commit** — `git commit -m "Tamper: read a branch's full tree from GitHub, refusing a truncated one"`.

---

### Task 8: The tamper check

**Files:**
- Create: `src/tamper/disk.rs`
- Modify: `src/tamper/mod.rs`
- Test: `tests/tamper.rs` (add)

**Interfaces:**
- Consumes: `Entry`, `branch_tree` (Task 7); `Protected` (plan 1).
- Produces:
  - `pub fn git_blob_sha(content: &[u8]) -> String` — SHA-1 of `blob <len>\0<content>`, lower-case hex.
  - `pub fn disk_entries(root: &Path, protected: &Protected) -> Result<BTreeMap<String, Entry>, String>` — walks `root` without following symlinks, skipping `.git` (a directory or file named exactly `.git` at any depth); keeps every file, symlink and nested repository whose repo path `Protected::matches`; a regular file → mode `100755` if any execute bit is set else `100644`, sha of its bytes; a symlink → mode `120000`, sha of its target path's bytes (as git stores it); a directory holding a `.git` entry below the root → mode `160000` with sha `""` (a submodule: compared by presence only); an unreadable file or directory → Err naming it.
  - `pub fn compare(github: &BTreeMap<String, Entry>, disk: &BTreeMap<String, Entry>, protected: &Protected) -> Result<(), Vec<String>>` — over the protected paths only: each path in one map but not the other, or with a different mode or sha (submodules: presence only), is one message (`".github/ci.yml differs from <branch> on GitHub"`, `"… is missing from the checkout"`, `"… is not in <branch> on GitHub"`).
  - `pub fn tamper_check(gh: &dyn Gh, repo: &str, branch: &str, root: &Path, protected: &Protected) -> Result<(), Vec<String>>` — `branch_tree` + `disk_entries` + `compare`; any error is one message.

- [ ] **Step 1: Write the failing tests** (temp checkouts; scripted trees built with `git_blob_sha`): `blob_sha_matches_git` (`git_blob_sha(b"hello\n")` == `ce013625030ba8dba906f756967f9e9ca394464a`, git's own); `identical_passes`; `changed_file_fails`; `missing_file_fails`; `extra_untracked_file_fails` (a new `.github/x.yml`); `ignored_file_counts` (a `.claude/settings.local.json` that a `.gitignore` would ignore → fails: the walk ignores `.gitignore`); `nested_claude_md_fails` (`docs/sub/CLAUDE.md` not on GitHub); `mode_change_fails` (`chmod +x` a protected file); `symlink_compared_as_link` (a protected path replaced by a symlink to identical content → fails); `unprotected_changes_ignored` (`src/main.rs` differs → passes); `dot_git_skipped` (a `.git/config` on disk is never compared); `unreadable_file_fails` (mode `000`; skip the row when running as root); `truncated_tree_fails_the_check`.
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement.** **Step 4: Run** — PASS; full checks.
- [ ] **Step 5: Commit** — `git commit -m "Tamper: a checkout's protected files must equal GitHub's, byte for byte and mode for mode"`.
