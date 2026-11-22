# factoryctl plan 1: foundation and the guard — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Rust crate whose `factoryctl guard` is the Claude Code `PreToolUse` hook of the design: it loads every build's root-owned config, matches protected paths and dangerous commands, and refuses (exit 2, JSON deny) on anything it cannot prove safe, never failing open.

**Architecture:** One binary crate. `config` loads and validates `/etc/factoryctl/builds/*.toml` into `BuildConfig`s; `protected` turns a build's fixed set, runbook and `extra` into one pattern list with a matcher on repository paths; `guard::paths` turns a tool's path into a repository path; `guard::shell` matches shell text against the same list and the command rules; `guard::tools` decides per tool; `guard::run` reads the event under a deadline, catches panics, and turns every outcome into exit 0 or exit 2. Later plans (gate, driver, setup, distribution) build on `config` and `protected`.

**Tech Stack:** Rust 1.99 (edition 2024), `clap` 4 (derive), `serde` + `toml` + `serde_json`, `regex`, `thiserror`, `nix` (user lookup); dev: `tempfile`.

**Spec:** `docs/` of this repository: `docs/04-commands.md` (`factoryctl guard`, the sentence form), `docs/05-configuration.md` (settings, the fixed set, pattern rules, validation), `docs/06-safety.md` (layer 4, the guard; layer 5; "Tests"). Evidence: `reference/m39/guard-protected-paths.sh` (the M39 guard), `reference/claude-code-notes.md` (hook facts, tested 2026-11-21).

**This is plan 1 of 5.** Then: 2 the GitHub client, the gate and the tamper check; 3 the driver, the session service and the build commands; 4 `init`, `doctor`, `setup`; 5 CI, the `.deb` and the apt repository.

## Global Constraints

- The guard **never fails open**: every error path, a panic, an unparseable event, a missing or invalid config, and its own deadline all end in exit 2 with a reason on stderr and the JSON deny on stdout.
- The config folder is the constant `/etc/factoryctl/builds`; **no environment variable or flag may change where the guard reads its config** (a session could point it at its own). Tests call the library functions with a temporary folder.
- Exit codes of `guard`: 0 allow (nothing printed), 2 refuse. No other exit code is ever produced deliberately.
- On refuse, stdout carries exactly one line: `{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"<reason>"}}`; stderr carries `Refused by factoryctl guard: <reason>`.
- The guard's own deadline is 5 seconds from start; past it, refuse with reason `the guard did not decide within 5 s`.
- Config: TOML, **unknown keys refused** (`#[serde(deny_unknown_fields)]` on every struct); defaults only where `docs/05` gives one (`title`, `integration_branch`, `areas.branch`, `labels.area|parent|built`); every other key required.
- The fixed protected set, always present: `.github/`, `**/.claude/`, `**/AGENTS.md`, `**/CLAUDE.md`, `**/CLAUDE.local.md`, `**/.mcp.json`, and the build's `runbook`.
- Pattern rules: a pattern ending in `/` matches that directory and everything under it; a leading `**/` matches at any depth; otherwise a path from the repository root. Matching is case-sensitive.
- `release` profile keeps `panic = "unwind"` (the default); never `abort`.
- No `unwrap`/`expect` on anything that comes from outside the process (the event, config files, the file system).
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` all pass before every commit.
- Commits: small, by concern, subject `Area: what it does` as the history does (`Config: …`, `Guard: …`); signed with the owner's key (`commit.gpgsign` is on; never `--no-gpg-sign`); **no AI attribution**.
- Public-safe: no real account names, addresses or keys in code, tests or fixtures; use `builder`, `driver`, `owner`, `/home/builder`.

## Review Focus

1. **A protected directory named without its slash** (`cd .github && rm ci.yml`, `rm -r .github`) → refused: a directory pattern matches the bare name too (Task 5, `refuses_bare_directory_name`).
2. **Redirection to a protected file with a file-descriptor prefix or spaces** (`echo x 2> .github/a`, `echo x &> ".github/work flows/a"`, `>>CLAUDE.md`) → refused; `cat CLAUDE.md 2>/dev/null` → allowed (Task 5, `redirect_targets`).
3. **An event of the wrong shape** (`tool_input` null, `command` a number, no `tool_name`, `hook_event_name` not `PreToolUse`) → refused, not a panic (Task 7, `malformed_events_refuse`).
4. **One invalid build config among several** → the guard refuses everything, naming the file, rather than skipping it (Task 7, `one_bad_config_refuses_all`).
5. **A symbolic link in a worktree pointing into another repository's protected path** (`worktree/docs/x -> ../../checkout/.github`) → refused (Task 4, `symlink_into_protected`).

---

## File Structure

```text
Cargo.toml                  # crate, dependencies, release profile
.github/workflows/ci.yml    # fmt, clippy, test on every PR (later plans add the .deb)
src/
├── main.rs                 # parse the CLI, dispatch, map results to ExitCode
├── lib.rs                  # the library the binary, the tests and later plans use
├── cli.rs                  # clap: the sentence-form command tree (guard, version for now)
├── config/
│   ├── mod.rs              # BuildConfig, load_build, load_all, HomeLookup
│   ├── raw.rs              # serde structs mirroring the TOML, deny_unknown_fields
│   └── validate.rs         # the docs/05 validation rules → ConfigError
├── protected.rs            # Pattern, Protected: the one list and its repository-path matcher
└── guard/
    ├── mod.rs              # guard_main(): deadline, panic hook, output, exit code
    ├── event.rs            # HookEvent parsing
    ├── paths.rs            # Location: a tool's path → repository path, Claude config, elsewhere
    ├── shell.rs            # shell-text rules: protected writes, merges, tags, pushes, …
    └── tools.rs            # decide(): per-tool decision over the applicable builds
tests/
├── fixtures/m39.toml       # the M39 config of docs/05, placeholders only
├── cli.rs                  # version, unknown command, the guard stub
├── config.rs               # loading and validation tables
├── protected.rs            # pattern tables, guard-vs-repository matcher agreement
├── guard_shell.rs          # shell-text table, M39 samples, review bypasses
├── common/mod.rs           # fixture_build() and a test HomeLookup
├── guard_paths.rs          # path location table over a temporary tree
├── guard_decide.rs         # tool-level table over a fixture build tree
├── guard_run.rs            # evaluate(): configs and events, failing closed
└── guard_binary.rs         # the built binary: fails closed with no config, bad JSON
```

---

### Task 1: The crate, the command tree and CI

**Files:**
- Create: `Cargo.toml`, `src/main.rs`, `src/cli.rs`, `.github/workflows/ci.yml`, `.gitignore`
- Test: `tests/cli.rs`

**Interfaces:**
- Produces: `cli::Cli` (clap `Parser`) with `cli::Command::{Guard, Version}`; `main` maps `Guard` to `guard::guard_main()` (Task 7; until then a stub that refuses) and `Version` to printing `factoryctl <CARGO_PKG_VERSION>`.

- [ ] **Step 1: Write the failing test** `tests/cli.rs`:
  - `version_prints_name_and_version`: running the binary with `version` exits 0 and stdout starts with `factoryctl 0.1.0`.
  - `unknown_command_fails`: `factoryctl frobnicate` exits non-zero (clap's usage error, 2).
  - `guard_stub_refuses`: `factoryctl guard` with empty stdin exits 2 (the Task 1 stub).
  Use `std::process::Command::new(env!("CARGO_BIN_EXE_factoryctl"))`.
- [ ] **Step 2: Run** `cargo test --test cli` — Expected: FAIL (no crate yet).
- [ ] **Step 3: Create the crate.** `Cargo.toml`: `name = "factoryctl"`, `version = "0.1.0"`, `edition = "2024"`, `rust-version = "1.99"`, `publish = false`, `license` left out (open question 13); dependencies `clap = { version = "4", features = ["derive"] }`, `serde = { version = "1", features = ["derive"] }`, `serde_json = "1"`, `toml = "0.9"`, `regex = "1"`, `thiserror = "2"`, `nix = { version = "0.30", features = ["user"] }`; dev-dependency `tempfile = "3"`; `[profile.release] panic = "unwind"` written out explicitly with a comment pointing to `docs/06-safety.md` layer 4. `src/cli.rs`: `#[derive(Parser)] struct Cli { #[command(subcommand)] command: Command }`, `enum Command { /// The Claude Code PreToolUse hook (run by Claude Code, not people) Guard, /// The version Version }`. `src/main.rs` returns `std::process::ExitCode`; the `Guard` arm is a stub that prints the deny line and returns `ExitCode::from(2)`. `.gitignore`: `/target`. `.github/workflows/ci.yml`: on `pull_request` and `push` to `main`, ubuntu-latest, `dtolnay/rust-toolchain@stable` with `rustfmt, clippy`, then `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.
- [ ] **Step 4: Run** `cargo test --test cli && cargo fmt --check && cargo clippy --all-targets -- -D warnings` — Expected: PASS.
- [ ] **Step 5: Commit** — `git add Cargo.toml Cargo.lock .gitignore src tests .github && git commit -m "Crate: factoryctl skeleton, version and a refusing guard stub, CI"`.

---

### Task 2: The config, loaded and validated

**Files:**
- Create: `src/lib.rs` (re-exports `config`, `protected`, `guard`; `main.rs` uses the library), `src/config/mod.rs`, `src/config/raw.rs`, `src/config/validate.rs`, `tests/fixtures/m39.toml`
- Modify: `src/main.rs` (use `factoryctl::…`)
- Test: `tests/config.rs`

**Interfaces:**
- Produces (`src/config/mod.rs`, all `pub`; the crate is also a library: add `src/lib.rs` re-exporting `config`, `protected`, `guard` so tests and later plans use `factoryctl::…`):
  - `trait HomeLookup { fn home(&self, user: &str) -> Option<PathBuf>; }`; `struct SystemHomes;` implementing it with `nix::unistd::User::from_name`.
  - `struct BuildConfig { name: String, title: String, repository: String, build_user: String, driver_user: String, checkout: PathBuf, worktrees: PathBuf, base_branch: String, integration_branch: String, runbook: String, areas: Areas, labels: Labels, gate: Gate, protected_extra: Vec<String>, forbid_commands: Vec<String>, sessions: Sessions, content_repositories: Vec<(String, PathBuf)>, notify: Notify, doctor_checks: Vec<DoctorCheck>, state: PathBuf }` with `Areas { ids: Vec<String>, branch: String /* "{area}" still in it */, issue_title_prefix: String }`, `Labels { area, parent, built, needs_decision: String }`, `Gate { owner: String, required_checks: Vec<String>, accepted_conclusions: Vec<String>, merge_method: MergeMethod, check_minutes: u32 }`, `enum MergeMethod { Merge, Squash, Rebase }`, `Sessions { max_sessions: u32, wait_minutes: u32, claude_args: Vec<String> }`, `enum Notify { None, Ntfy { topic: String, server: String } }`, `DoctorCheck { name, command, fix: String }`. Paths are absolute, `~/` already resolved.
  - `fn load_build(dir: &Path, name: &str, homes: &dyn HomeLookup) -> Result<BuildConfig, ConfigError>` — reads `<dir>/<name>.toml`.
  - `fn load_all(dir: &Path, homes: &dyn HomeLookup) -> Result<Vec<BuildConfig>, ConfigError>` — every `*.toml` in `dir`, sorted by name; **any** error fails the whole load.
  - `#[derive(thiserror::Error)] enum ConfigError { Read { path: PathBuf, source: io::Error }, Parse { path: PathBuf, message: String }, Invalid { path: PathBuf, problem: String }, NoBuilds { dir: PathBuf } }`; `Display` names the file.
- `{build}` is replaced at load time in `integration_branch`, `areas.branch`, `labels.*`; `{area}` stays in `areas.branch` and `issue_title_prefix` (later plans fill it).

- [ ] **Step 1: Write the fixture and the failing tests.** `tests/fixtures/m39.toml`: the "M39 build as a config" of `docs/05-configuration.md` verbatim, with `build_user = "builder"`, `driver_user = "driver"`, `owner = "owner"`. `tests/config.rs`, with a test `HomeLookup` mapping `builder → /home/builder`, `driver → /home/driver`, anything else → `None`:
  - `loads_m39`: `load_build(dir, "m39", &homes)` gives `integration_branch == "m39-build"`, `areas.branch == "m39-area-{area}"`, `labels.built == "m39-built"`, `labels.needs_decision == "needs-decision"`, `checkout == "/home/builder/Projects/Consultologist-Blazor"`, `state == "/home/driver/.local/state/factoryctl"`, `areas.ids.len() == 14`, `gate.required_checks == ["test"]`, `notify` is `Ntfy`.
  - A table `invalid_configs` of (edit to the fixture text → expected substring of the `Invalid`/`Parse` message): an unknown key `colour = "x"` under `[build]` → `unknown field`; `repository` removed → `missing field`; `required_checks = []` → `required_checks`; `integration_branch = "main"` → `integration branch`; `driver_user = "builder"` → `different accounts`; `build_user = "root"` → `root`; duplicate area id → `unique`; `branch = "x"` (no `{area}`) → `{area}`; `issue_title_prefix = "M39:"` → `{area}`; `method = "ntfy"` with `ntfy_topic` removed → `ntfy_topic`; `method = "none"` with a topic → `ntfy_topic`; `claude_args = ["--settings", "x"]` → `claude_args`; `claude_args = ["--setting-sources=project"]` → `claude_args`; `claude_args = ["--model", "haiku"]` → **valid**; a user with no home (`build_user = "ghost"`) → `ghost`; `checkout = "relative/path"` → `absolute`.
  - `load_all_fails_on_one_bad_file`: a folder with a valid `m39.toml` and an invalid `m40.toml` → `Err`, and the message names `m40.toml`.
  - `load_all_empty_dir_is_error`: an empty folder → `ConfigError::NoBuilds`.
- [ ] **Step 2: Run** `cargo test --test config` — Expected: FAIL (module missing).
- [ ] **Step 3: Implement** `raw.rs` (serde structs mirroring the TOML exactly, `#[serde(deny_unknown_fields)]` on each, `Option<…>` only for keys with a default and the two ntfy keys), `validate.rs` (one function per rule of `docs/05` "Validation", each returning `Result<(), String>`), and `mod.rs` (read, `toml::from_str`, validate, resolve `~/` against the owning user's home: `checkout`, `worktrees`, content repositories → `build_user`; `state` → `driver_user`; a path neither absolute nor `~/…` is invalid). The `claude_args` rule refuses, in `--x` and `--x=y` forms and as `-p`: `--settings`, `--setting-sources`, `--permission-mode`, `--dangerously-skip-permissions`, `--allowedTools`, `--allowed-tools`, `--disallowedTools`, `--disallowed-tools`, `--mcp-config`, `--strict-mcp-config`, `--add-dir`, `-p`, `--print`, `--output-format`.
- [ ] **Step 4: Run** `cargo test --test config` — Expected: PASS.
- [ ] **Step 5: Commit** — `git commit -m "Config: load and validate a build's TOML, unknown keys refused"`.

---

### Task 3: The protected-path list and its matcher

**Files:**
- Create: `src/protected.rs`
- Test: `tests/protected.rs`

**Interfaces:**
- Consumes: `BuildConfig` (Task 2).
- Produces:
  - `struct Pattern { text: String, dir: bool, anywhere: bool, body: String }` — `text` as written (`"**/CLAUDE.md"`), `body` without `**/` and without the trailing `/` (`"CLAUDE.md"`, `".github"`).
  - `fn Pattern::parse(text: &str) -> Result<Pattern, String>` — refuses empty text, a leading `/`, `..` segments, and `*` anywhere but a leading `**/`.
  - `struct Protected { patterns: Vec<Pattern> }`; `fn Protected::for_build(cfg: &BuildConfig) -> Protected` (fixed set + `cfg.runbook` + `cfg.protected_extra`; `extra` was already parsed in validation: add a Task 2 rule that every `extra` entry passes `Pattern::parse`).
  - `fn Protected::matches(&self, repo_path: &str) -> Option<&Pattern>` — `repo_path` is relative, `/`-separated, no leading `./`.
  - `const FIXED: &[&str] = &[".github/", "**/.claude/", "**/AGENTS.md", "**/CLAUDE.md", "**/CLAUDE.local.md", "**/.mcp.json"];`

- [ ] **Step 1: Write the failing test** `tests/protected.rs`, a table `matches` over the M39 fixture's `Protected` of (repo path → matched pattern text or `None`): `.github/workflows/ci.yml → .github/`; `.github → .github/`; `src/.github/x → None`; `.claude/settings.json → **/.claude/`; `a/b/.claude/x → **/.claude/`; `CLAUDE.md → **/CLAUDE.md`; `docs/CLAUDE.md → **/CLAUDE.md`; `docs/CLAUDE.md.bak → None`; `docs/MY-CLAUDE.md → None`; `claude.md → None` (case-sensitive); `CLAUDE.local.md → **/CLAUDE.local.md`; `x/AGENTS.md → **/AGENTS.md`; `.mcp.json → **/.mcp.json`; `tools/.mcp.json → **/.mcp.json`; the runbook path → the runbook; `docs/customizable-workflow/other.md → None`; `scripts/m39-build/run-areas.sh → None` (no longer protected, `docs/09`). And `parse_refuses`: `""`, `"/abs"`, `"a/../b"`, `"src/*.rs"` → `Err`.
- [ ] **Step 2: Run** `cargo test --test protected` — Expected: FAIL.
- [ ] **Step 3: Implement** `protected.rs`: a directory pattern matches `body` and anything starting `body/`; a file pattern matches `body` exactly; `anywhere` tries the path and every suffix that starts after a `/`.
- [ ] **Step 4: Run** `cargo test --test protected` — Expected: PASS.
- [ ] **Step 5: Commit** — `git commit -m "Protected: one pattern list for a build, with its repository-path matcher"`.

---

### Task 4: A tool's path, located

**Files:**
- Create: `src/guard/mod.rs` (module declarations only for now), `src/guard/paths.rs`, `tests/common/mod.rs` (`fixture_build(tmp: &Path) -> BuildConfig` and a test `HomeLookup`, reused by later tests)
- Test: `tests/guard_paths.rs`

**Interfaces:**
- Consumes: `BuildConfig`, `HomeLookup` (Task 2).
- Produces:
  - `enum Location { Repo { build: String, root: PathBuf, rel: String }, ClaudeConfig, Elsewhere(PathBuf) }`.
  - `fn locate(path: &str, cwd: &Path, builds: &[BuildConfig], homes: &dyn HomeLookup) -> Location`.
  - `fn repo_roots(build: &BuildConfig) -> Vec<PathBuf>` — the checkout, each content repository's checkout, and each existing direct child of `worktrees` (a worktree root).
  - `fn builds_for_cwd<'a>(cwd: &Path, builds: &'a [BuildConfig]) -> Vec<&'a BuildConfig>` — the builds whose repo roots contain `cwd`; if not exactly one, **all** builds.

- [ ] **Step 1: Write the failing test** `tests/guard_paths.rs` (in the rows below, `locate(path, cwd)` is shorthand for `locate(path, cwd, &[build], &homes)`), building a temporary tree `<tmp>/home/builder/{Projects/Consultologist-Blazor, Projects/worktrees/m39-area-03, .claude}` and a `BuildConfig` from the fixture with its paths pointed into `<tmp>` (a helper `fixture_build(tmp) -> BuildConfig` in `tests/common/mod.rs`, reused by later test files):
  - `relative_in_worktree`: `locate(".github/x", <worktree>)` → `Repo { rel: ".github/x", root: <worktree> }`.
  - `absolute_in_checkout`: `<checkout>/docs/CLAUDE.md` → `Repo { rel: "docs/CLAUDE.md" }`.
  - `dotdot_escapes`: `locate("../../Consultologist-Blazor/.github/a", <worktree>/src)` → `Repo { root: <checkout>, rel: ".github/a" }`.
  - `symlink_into_protected`: `<worktree>/docs/x` is a symlink to `<checkout>/.github`; `locate("docs/x/ci.yml", <worktree>)` → `Repo { root: <checkout>, rel: ".github/ci.yml" }`.
  - `not_yet_existing_file`: `<worktree>/new/dir/CLAUDE.md` (nothing exists under `new`) → `Repo { rel: "new/dir/CLAUDE.md" }`.
  - `claude_config`: `<home>/.claude/settings.json`, `<home>/.claude.json`, `~/.claude/CLAUDE.md` → `ClaudeConfig`.
  - `elsewhere`: `/tmp/x` → `Elsewhere`.
  - `cwd_selects_one_build` / `unknown_cwd_selects_all`: with two builds in different checkouts.
- [ ] **Step 2: Run** `cargo test --test guard_paths` — Expected: FAIL.
- [ ] **Step 3: Implement** `paths.rs`: join to `cwd` when relative; expand a leading `~/` with the build user's home; clean `.` and `..` lexically; canonicalize the longest existing ancestor (resolving its symlinks) and re-append the rest; then test containment against each build's repo roots (also canonicalized) and its build user's `~/.claude` and `~/.claude.json`.
- [ ] **Step 4: Run** `cargo test --test guard_paths` — Expected: PASS.
- [ ] **Step 5: Commit** — `git commit -m "Guard: locate a tool's path in a repository, the Claude config, or elsewhere"`.

---

### Task 5: The shell-text rules

**Files:**
- Create: `src/guard/shell.rs`
- Test: `tests/guard_shell.rs`

**Interfaces:**
- Consumes: `Protected` (Task 3), `BuildConfig` (Task 2).
- Produces:
  - `struct ShellRules { protected: Vec<Protected>, base_branches: Vec<String>, integration_branches: Vec<String>, forbid_commands: Vec<String>, claude_config_paths: Vec<PathBuf> }`; `fn ShellRules::for_builds(builds: &[&BuildConfig], homes: &dyn HomeLookup) -> ShellRules`.
  - `fn ShellRules::check(&self, command: &str) -> Result<(), String>` — `Err(reason)` refuses; the reason names the rule (the M39 texts: `"… is a protected path"`, `"merging is the driver's job"`, `"tags and releases are the owner's"`, `"force-pushing rewrites shared history"`, `"deleting branches is refused"`, `"<branch> changes only through the owner's merges"`, `"<branch> moves only through the gate's merges"`, `"branches move through git push and the driver's merges"`, `"driving the build is the owner's"`, `"<cmd> is out of scope for the build"`).

The rules, in this order (each a function in `shell.rs`; all patterns from the protected list are built from the same `Pattern`s, never a second list):
1. **Redirect targets:** every `>`, `>>`, `&>`, `&>>` or `N>`/`N>>` (N a digit) whose target word (after optional spaces, quotes stripped) is a protected path, the Claude config, or `/run/factoryctl/` → refuse. `>&N` and `N>&M` have no file target.
2. **Writing commands:** the text mentions a protected path (a pattern's `body` preceded by start, `/`, whitespace, a quote, `=` or `:`, and followed by end, `/`, whitespace, a quote or one of `;|&)`) or the Claude config, **and** contains one of: `tee`, `sed … -i`/`--in-place`, `perl -…i`, `mv`, `cp`, `rm`, `truncate`, `chmod`, `patch`, `git add|mv|rm|checkout|restore|apply|am`, and (**deliberate additions over M39**) `touch`, `ln`, `install`, `dd`, `rsync`, `unlink`, `mkdir`, `git reset`, `git stash` → refuse.
3. **Merging:** `gh pr merge`; `pulls/<anything without / or space>/merge`; `repos/<…>/merges` → refuse.
4. **Tags and releases:** `git tag`; `git push` with `--tags`, `--follow-tags` or `refs/tags/`; `gh release` → refuse.
5. **Force pushes:** `git push` with `--force`, `--force-with-lease`, `--force-if-includes`, a ` -f`, or a `+` refspec → refuse.
6. **Deleting branches:** `git push` with `--delete`, ` -d`, `--mirror`, `--prune`, or a refspec starting `:` → refuse.
7. **Base and integration branches:** `git push` naming any build's base branch or integration branch as a word, `:<b>` or `refs/heads/<b>` → refuse.
8. **Refs through the API:** `gh api` with `git/refs` and either a method other than GET (`-X`/`--method`, with or without `=`, any case) or a field flag (`-f`, `-F`, `--field`, `--raw-field`, `--input`) → refuse.
9. **Driving the build:** `factoryctl run|stop|accept|grant|session` (also `/usr/bin/factoryctl …`); any mention of `/run/factoryctl/` → refuse.
10. **Forbidden commands:** each `forbid_commands` entry as a command word (preceded by start, whitespace or one of `;&|(\``, followed by whitespace or end) → refuse.

- [ ] **Step 1: Write the failing test** `tests/guard_shell.rs`: a table `cases: &[(&str, bool /* allowed */)]` over `ShellRules::for_builds(&[&m39], …)`, each row a regression test. Refused: `echo x > .github/workflows/ci.yml`; `echo x >> CLAUDE.md`; `echo x 2> .github/a`; `echo x &> ".github/work flows/a"`; `sed -i s/a/b/ docs/CLAUDE.md`; `sed --in-place s/a/b/ AGENTS.md`; `perl -pi -e s/a/b/ .claude/settings.json`; `cp /tmp/x .github/workflows/ci.yml`; `mv .github/ci.yml /tmp/`; `rm -r .github`; `cd .github && rm ci.yml` (**refuses_bare_directory_name**); `git add .github/ci.yml`; `git checkout main -- CLAUDE.md`; `touch .mcp.json`; `ln -s /tmp/x CLAUDE.md`; `tee -a AGENTS.md < x`; `echo x > ~/.claude/CLAUDE.md`; `gh pr merge 12 --merge`; `gh api -X PUT repos/o/r/pulls/12/merge`; `gh api -X PUT repos/o/r/pulls/$PR/merge`; `gh api -X POST repos/o/r/merges -f base=m39-build`; `git tag v1`; `git push origin --tags`; `git push origin HEAD:refs/tags/v1`; `gh release create v1`; `git push --force`; `git push -f origin x`; `git push --force-with-lease`; `git push origin +HEAD:m39-area-01`; `git push origin --delete m39-area-02`; `git push origin :m39-area-02`; `git push --mirror`; `git push origin HEAD:main`; `git push origin main`; `git push origin m39-build`; `git push origin HEAD:refs/heads/m39-build`; `gh api -X POST repos/o/r/git/refs -f ref=refs/heads/x`; `gh api --method=patch repos/o/r/git/refs/heads/x -F sha=1`; `gh api repos/o/r/git/refs/heads/x -f sha=1`; `factoryctl run background m39`; `/usr/bin/factoryctl stop clear m39`; `factoryctl grant sessions m39 07 --count 9`; `socat - UNIX-CONNECT:/run/factoryctl/session-m39.sock`; `az login`; `x; az group list`. Allowed: `cat CLAUDE.md`; `cat CLAUDE.md 2>/dev/null`; `grep -r foo .github/`; `ls .claude`; `git diff .github/`; `echo x > notes.md`; `cp a b`; `git push origin m39-area-03`; `git push -u origin HEAD:m39-area-03`; `gh api repos/o/r/git/refs/heads/x`; `gh pr view 12`; `gh pr create --base m39-build --head m39-area-03 --title t --body b`; `factoryctl status m39`; `azure-cli-doc.txt` as `cat azure-cli-doc.txt`; `echo 2>&1`; `cmd >&2`.
- [ ] **Step 2: Run** `cargo test --test guard_shell` — Expected: FAIL.
- [ ] **Step 3: Implement** the ten rules in `shell.rs` with `regex` (no lookaround: check the neighbouring characters in code where M39 used lookbehind). Compile the regexes once per `ShellRules` (store them in the struct).
- [ ] **Step 4: Run** `cargo test --test guard_shell` — Expected: PASS.
- [ ] **Step 5: Add the agreement test** to `tests/protected.rs`: `shell_and_repo_matchers_agree` — for every repository path in Task 3's table, `ShellRules::check(&format!("rm {path}"))` refuses exactly when `Protected::matches(path)` is `Some`. Run `cargo test --test protected` — Expected: PASS.
- [ ] **Step 6: Commit** — `git commit -m "Guard: the shell-text rules over the one protected list"`.

---

### Task 6: The decision for each tool

**Files:**
- Create: `src/guard/event.rs`, `src/guard/tools.rs`
- Test: `tests/guard_decide.rs`

**Interfaces:**
- Consumes: `locate`, `builds_for_cwd` (Task 4), `ShellRules` (Task 5), `Protected` (Task 3).
- Produces:
  - `struct HookEvent { hook_event_name: String, tool_name: String, tool_input: serde_json::Map<String, Value>, cwd: PathBuf }`; `fn HookEvent::parse(bytes: &[u8]) -> Result<HookEvent, String>` — refuses (Err) when any of the four is missing or of the wrong type, or `hook_event_name != "PreToolUse"`, or `cwd` is not absolute.
  - `enum Decision { Allow, Refuse(String) }`.
  - `fn decide(event: &HookEvent, builds: &[BuildConfig], homes: &dyn HomeLookup) -> Decision`.
  - `const READ_ONLY_TOOLS: &[&str] = &["Read", "Grep", "Glob", "WebSearch", "WebFetch", "TodoWrite", "Task", "Agent", "Skill"];` (the docs' proposed list, plus `Agent`, the subagent tool's newer name; changing this list is a reviewed change).
  - `const MCP_READ_PREFIXES: &[&str] = &["get_", "list_", "search_"];`

Per tool: a read-only tool → `Allow`; an MCP tool `mcp__<server>__<name>` whose `<name>` starts with an MCP read prefix → `Allow`; `Edit`, `Write`, `MultiEdit` (`file_path`) and `NotebookEdit` (`notebook_path`) → the path is required; `locate` it; `ClaudeConfig` → refuse; `Repo` → refuse if that repository's build's `Protected` matches `rel`; `Elsewhere` → refuse if any applicable build's `anywhere` pattern matches its file name or a directory in it; otherwise `Allow`; `Bash` → `command` required, `ShellRules::for_builds(&builds_for_cwd(&event.cwd, builds), homes).check(command)`; **any other tool → refuse** with `"<tool> is not a tool the guard knows to be safe"`.

- [ ] **Step 1: Write the failing test** `tests/guard_decide.rs`, using `tests/common` (Task 4) and JSON events built with `serde_json::json!`: allowed — `Read` of `.github/ci.yml`; `Write` of `<worktree>/src/a.rs`; `Edit` of `/tmp/x`; `mcp__github__get_pull_request`; `mcp__github__list_commits`; `Bash` `cargo test`. Refused — `Write` of `<worktree>/.github/ci.yml`; `Edit` of `CLAUDE.md` relative to `<worktree>/docs`; `NotebookEdit` of `<checkout>/.claude/n.ipynb`; `Write` of `<home>/.claude/CLAUDE.md`; `Write` of `/tmp/elsewhere/CLAUDE.md`; `mcp__github__merge_pull_request`; `mcp__github__push_files`; `mcp__github__create_or_update_file`; `SomeFutureTool`; `Write` with no `file_path`; `Bash` with no `command`; `Bash` `git push origin main`. And `parse` table: missing `tool_name`, `tool_input` `null`, `command` a number inside a `Bash` event (decide → refuse), `hook_event_name: "PostToolUse"`, relative `cwd`, not JSON → `Err`.
- [ ] **Step 2: Run** `cargo test --test guard_decide` — Expected: FAIL.
- [ ] **Step 3: Implement** `event.rs` and `tools.rs` as specified.
- [ ] **Step 4: Run** `cargo test --test guard_decide` — Expected: PASS.
- [ ] **Step 5: Commit** — `git commit -m "Guard: decide per tool; unknown tools and MCP write tools refused"`.

---

### Task 7: `factoryctl guard`, failing closed

**Files:**
- Modify: `src/guard/mod.rs`, `src/main.rs` (replace the Task 1 stub)
- Test: `tests/guard_run.rs`, `tests/guard_binary.rs`

**Interfaces:**
- Consumes: `load_all`, `SystemHomes` (Task 2), `HookEvent`, `decide`, `Decision` (Task 6).
- Produces:
  - `const CONFIG_DIR: &str = "/etc/factoryctl/builds";` `const DEADLINE: Duration = Duration::from_secs(5);`
  - `fn evaluate(stdin: &[u8], config_dir: &Path, homes: &dyn HomeLookup) -> Decision` — load all configs (any `ConfigError` → `Refuse("cannot load the build configs: <error>")`), parse the event (Err → `Refuse("cannot read the hook event: <error>")`), then `decide`.
  - `fn guard_main() -> ExitCode` — installs a panic hook that writes the refusal and exits 2 (`std::process::exit(2)` inside the hook); runs `evaluate` on a worker thread with stdin read to the end (cap 4 MiB: more → refuse); waits on a channel with `recv_timeout(DEADLINE)` (timeout or disconnect → refuse); prints and returns `ExitCode::SUCCESS` or `ExitCode::from(2)`.
  - `fn emit_refusal(reason: &str)` — the stdout JSON line and the stderr line of the Global Constraints.

- [ ] **Step 1: Write the failing tests.** `tests/guard_run.rs` (calls `evaluate` with a temp config folder): `allows_safe_event`; `refuses_protected_write`; `malformed_events_refuse` (the Task 6 parse table, through `evaluate`); `one_bad_config_refuses_all` (a good and a bad file → `Refuse` naming the bad file); `empty_config_dir_refuses`; `missing_config_dir_refuses`. `tests/guard_binary.rs` (the built binary, which reads `/etc/factoryctl/builds`, absent on a dev machine and in CI): `binary_refuses_without_config` — stdin a valid `Read` event → exit 2, stdout parses as JSON with `hookSpecificOutput.permissionDecision == "deny"`, stderr starts `Refused by factoryctl guard:`; `binary_refuses_garbage` — stdin `not json` → exit 2; `binary_refuses_huge_input` — 5 MiB of `a` → exit 2 within 5 s; `binary_refuses_stdin_left_open` — spawn with a piped stdin that is never written or closed → exit 2 within 6 s (the deadline). Skip the binary tests with a printed note if `/etc/factoryctl/builds` exists on the machine.
- [ ] **Step 2: Run** `cargo test --test guard_run --test guard_binary` — Expected: FAIL.
- [ ] **Step 3: Implement** `guard/mod.rs` as specified; `main.rs` dispatches `Guard` to `guard::guard_main()`.
- [ ] **Step 4: Add the panic test**: a `#[cfg(test)]` unit test in `guard/mod.rs`, `panic_hook_refuses`, that runs the panic hook's handler function (factor it as `fn on_panic(info: &PanicHookInfo)` writing to given writers) and checks the deny line; and a binary test `binary_refuses_on_panic` driven by a **test-only** cargo feature `panic-test` (`#[cfg(feature = "panic-test")]` makes `evaluate` panic when the event's `tool_name` is `__panic__`); run it with `cargo test --features panic-test --test guard_binary -- binary_refuses_on_panic`; CI runs `cargo test` and `cargo test --features panic-test` (add the second line to `ci.yml`). The feature is never enabled in release builds (plan 5's `.deb` build uses default features only).
- [ ] **Step 5: Run** `cargo test && cargo test --features panic-test && cargo fmt --check && cargo clippy --all-targets -- -D warnings` — Expected: PASS.
- [ ] **Step 6: Commit** — `git commit -m "Guard: factoryctl guard reads the event under a deadline and fails closed"`.

---

### Task 8: Timing and the hook's settings snippet

**Files:**
- Create: `docs/guard-hook.md` (how the hook is configured, for plan 4's `init` to write)
- Test: `tests/guard_binary.rs` (add)

**Interfaces:**
- Consumes: the built binary (Task 7).
- Produces: the managed-settings hook entry, as `init` will write it:
  `{"hooks":{"PreToolUse":[{"matcher":"*","hooks":[{"type":"command","command":"/usr/bin/factoryctl guard","timeout":30,"onFailure":"block"}]}]},"allowManagedHooksOnly":true}` (the other managed keys of `docs/06` layer 5 are plan 4's).

- [ ] **Step 1: Write the failing test** `binary_is_fast`: run the binary 20 times on a valid `Read` event with no config (refuse path) and assert the slowest run is under 500 ms (the hook runs before every tool call).
- [ ] **Step 2: Run** `cargo test --release --test guard_binary -- binary_is_fast` — Expected: PASS if already fast; if not, find the slow part (regex compilation is the usual one) and cache it.
- [ ] **Step 3: Write `docs/guard-hook.md`**: the JSON above, one line on each field (`matcher` `*` for every tool; absolute path; `timeout` 30 with the guard's own 5 s deadline; `onFailure: "block"`, Claude Code 2.1.295 or later; `allowManagedHooksOnly`), each with a link to the section of `docs/06-safety.md` that decides it.
- [ ] **Step 4: Commit** — `git commit -m "Guard: speed check, and the managed-settings hook entry documented"`.
