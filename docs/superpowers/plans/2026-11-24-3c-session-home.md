# Plan 3c: the session's home (closing the persistence gap) — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every session starts in an empty private home filled from a root-owned template. Only
the configured persistent folders survive a session, and the git repositories in them are
fingerprinted. The configuration changes only through `stage config` and `accept config`.

**Architecture:**
- **The unit** mounts an empty home (`TemporaryFileSystem=`), binds the `binds` folders in, binds
  root-owned folders in read-only, and loads the secrets with `LoadCredential=`.
- **The root step** (`ExecStartPre=+`, outside the namespace) fingerprints what the session will
  start from: the template and every git repository in the persistent folders. It installs a
  staged template when the owner accepted one.
- **The wrapper** (inside the namespace, as the build user) copies the template into the empty
  home and places the secrets. It then runs housekeeping and `claude` by absolute, root-owned
  paths, with `PATH` the system's alone.

**Tech Stack:** Rust 1.100 (edition 2024; `rust-version` 1.99). Existing crates only (`nix` gains
features if a task needs them, said in its report). Docker with the Ubuntu 26.04 systemd image of
`tests/container/`.

**Spec:** `docs/superpowers/specs/2026-11-24-3c-session-home-design.md` (approved 2026-11-24). It
rests on `docs/06-safety.md` layer 6, `docs/07-build-server.md`, `docs/04-commands.md` and
`docs/05-configuration.md`. Read the spec before any task.

## Global Constraints

- **The root step never fails open.** Every input that cannot be read or checked is a refusal
  naming it (exit 3, the session does not start).
- **Nothing is followed as root.** Reads are `O_NOFOLLOW | O_NONBLOCK` and `fstat`-checked, as in
  3b. Links are allowed only by 3b's rule: relative, inside their item, judged by their text.
- **No secret is ever printed.** That covers `stage config`, `accept config`, the event log,
  control lines, refusals and test output. A secret-looking file is named, never shown.
- **Paths are fixed, derived from the build name** (CLAUDE.md: defaults only where they follow
  from the build name):
  - template `/etc/factoryctl/templates/<build>/`, root, folders `0755`, files `0644` or `0755`;
  - credentials `/etc/factoryctl/credentials/<build>/`, root `0700`, files `0600`;
  - baseline `/var/lib/factoryctl/<build>/baseline.json`, as in 3b;
  - staging `<state>/<build>/home-next/`, driver user `0700`.
- **Credential file names:** `claude-token`, `gh-token`, `signing-key`, and `ssh/<host-alias>`.
  The credential ids in the unit are `claude-token`, `gh-token`, `signing-key` and
  `ssh-<host-alias>`.
- **Tool paths:** `/usr/local/bin/claude`, `/usr/bin/git`, `/usr/bin/ssh`, `/usr/bin/gh`.
  - Each must be root-owned and not group- or other-writable, and so must its folder. Otherwise
    the wrapper refuses.
  - The unit's `PATH` is exactly `/usr/local/bin:/usr/bin`.
- **The accept request:** line 1 is `nonce <32 lowercase hex>`. An optional line 2 is
  `staged <64 lowercase hex>`. Nothing else is allowed.
- **The baseline format is 2.** A format-1 baseline is refused with exactly: `the baseline was
  recorded before plan 3c: run factoryctl stage config <build> and factoryctl accept config
  <build>`.
- **The new config table `[home]`** is required and has no defaults:
  - `binds`: a list of `~/` folders;
  - `read_only_binds`: a table mapping a `~/` target to an absolute root-owned source.
- **Public-safe:** placeholders only (`builder`, `driver`, `m39`, `example.invalid`). No real
  token is ever committed.
- **Checks before every commit:**
  - `cargo fmt --check`;
  - `cargo clippy --all-targets -- -D warnings`, with and without `--features panic-test`;
  - `cargo test` and `cargo test --features panic-test`.

  Commits are signed. If signing fails, stop with the changes staged. No AI attribution.

## Review Focus

1. **A repository a session creates in a `binds` folder** (`~/Projects/new/.git` with a hook)
   must be found and refused at the next root step. It must not be skipped because it is new or
   deep (Task 4 `new_repository_in_binds_refused`).
2. **A template edited between `accept config` and the next session** must not be installed: the
   hash is checked as root, at install (Task 6 `staged_copy_changed_after_accept_refused`).
3. **A crash between the template swap and the baseline write** must leave a state the next
   session refuses, never one it accepts silently (Task 6 `crash_after_swap_refused_next_time`).
4. **A tool binary or its folder writable by the build user** must make the wrapper refuse before
   anything runs (Task 8 `writable_tool_refused`).
5. **A secret** must never reach output: a private key placed in the staged copy, a token in a
   credential file, or an error message quoting a credential file's content (Task 7
   `secret_never_printed`, Task 8 `credentials_never_logged`).

---

### Task 1: The mounts, proved in the container first

The design depends on systemd mounts that are *to verify*. This task proves them before any code
relies on them. If a row fails, **stop and report BLOCKED**: the owner decides design A.

**Files:**
- Create `tests/container/home-probe.sh`. It reuses `tests/container/Dockerfile` and is
  standalone: no factoryctl code, a hand-written unit.
- Append a dated section to `reference/systemd-notes.md`.

**Interfaces:**
- Consumes: none.
- Produces: the observed facts the later tasks rely on. Each is a row PASS/FAIL, with the systemd
  version.

- [ ] **Step 1: Write the probe.** A socket-activated unit for user `builder` (home `/home/builder`)
  with:
  - `TemporaryFileSystem=/home/builder:mode=0700,uid=<builder uid>,gid=<builder gid>`;
  - `BindPaths=/home/builder/Projects`;
  - `BindReadOnlyPaths=/opt/probe-ro:/home/builder/.cache/ro`;
  - `LoadCredential=probe-token:/etc/factoryctl/credentials/m39/claude-token` and a second line
    loading the folder `/etc/factoryctl/credentials/m39/ssh`;
  - `ProtectSystem=strict`, `ReadWritePaths=/home/builder/Projects`, `PrivateTmp=yes`,
    `NoNewPrivileges=yes`;
  - `ExecStartPre=+` a script recording what root sees at `/home/builder`;
  - `ExecStart=` a script recording what the session sees.

  Rows:
  1. The session's home is a tmpfs, owned by builder, mode `0700`, empty except the bind mount
     points.
  2. `~/Projects` is the real folder, writable, and a file written there is on the host afterwards.
  3. A file written elsewhere in the home is gone on the host and in the next session.
  4. `~/.cache/ro` is readable and not writable.
  5. `$CREDENTIALS_DIRECTORY/probe-token` holds the file. Record whether the folder line loaded
     `ssh/*`, and under which names.
  6. `ExecStartPre=+` sees the **real** `/home/builder` (not the tmpfs).
  7. `/etc/factoryctl/credentials` is not readable by the session except through
     `$CREDENTIALS_DIRECTORY`.
  8. `/usr/local/bin` holds a root-owned stub `claude`, and it runs with
     `PATH=/usr/local/bin:/usr/bin`.
- [ ] **Step 2: Run it.** `bash tests/container/home-probe.sh`. Expected: 8 PASS. If any FAIL:
  stop, report BLOCKED with the rows' output.
- [ ] **Step 3: Record.** Append "Tested 2026-11-<day>: the per-session home (plan 3c)" to
  `reference/systemd-notes.md`, with each row's observed result, the systemd version and the
  image digest. Settle the folder-`LoadCredential=` question there; Task 9 follows it.
- [ ] **Step 4: Commit.** `Tests: the per-session home's mounts, probed under systemd` (the probe)
  and `Reference: the per-session home's mounts under systemd` (the notes).

---

### Task 2: The config's `[home]` table and the fixed paths

**Files:**
- Modify `src/config/raw.rs`, `src/config/mod.rs`, `src/state/mod.rs`.
- Test `tests/config.rs` (rows added) and `tests/state.rs`.
- Update the fixtures that hold a full config (`tests/fixtures/*.toml`; add `[home]`).

**Interfaces:**
- Produces:
  - `pub struct Home { pub binds: Vec<PathBuf>, pub read_only_binds: Vec<(PathBuf /*target in home*/, PathBuf /*source*/)> }`;
  - `BuildConfig.home: Home`;
  - `impl BuildConfig { pub fn template_dir(&self) -> PathBuf; pub fn credentials_dir(&self) -> PathBuf }`,
    returning `/etc/factoryctl/templates/<name>` and `/etc/factoryctl/credentials/<name>`;
  - `pub const TEMPLATES_ROOT: &str = "/etc/factoryctl/templates"` and
    `pub const CREDENTIALS_ROOT: &str = "/etc/factoryctl/credentials"`;
  - `StatePaths::home_next(&self) -> PathBuf`, giving `<dir>/home-next`.

- [ ] **Step 1: Tests.**
  - `home_table_required` (a config without `[home]` → error naming `home`);
  - `binds_resolved_against_build_user_home` (`~/Projects` → `/home/x/Projects`);
  - `binds_must_be_under_home` (`/srv/x` → refused);
  - `binds_not_nested` (`~/a` and `~/a/b` → refused);
  - `checkout_worktrees_content_inside_a_bind` (each outside every bind → refused, naming it);
  - `read_only_binds_source_absolute_target_under_home`;
  - `read_only_bind_target_not_in_a_bind`;
  - `fixed_paths` (`template_dir()` = `/etc/factoryctl/templates/m39`);
  - `home_next_path`.
- [ ] **Step 2–4:** fail, implement, pass. `binds` and `read_only_binds` use the same `~/` and
  cleaning rules as `checkout`. Unknown keys are refused (`deny_unknown_fields`).
- [ ] **Step 5: Commit.** `Config: the [home] table, and the template and credentials paths`.

---

### Task 3: The fingerprint reads the template, not the real home

**Files:** Modify `src/fingerprint.rs`. Test `tests/fingerprint.rs`.

**Interfaces:**
- Consumes: 3b's walker, link rule, git allow list and limits.
- Produces:
  - `pub struct Sources { pub template: PathBuf, pub checkouts: Vec<PathBuf>, pub repositories: Vec<PathBuf> }`.
    It replaces `home`. `repositories` is filled by Task 4 and empty until then.
  - Keys:
    - `template/<path>` for the **whole** template tree;
    - `checkout/…` and `worktree:<n>/…` as in 3b;
    - `repo:<path relative to the build user's home>/.git/…` for Task 4's repositories.
  - `pub fn content_hash(fp: &Fingerprint) -> String`: SHA-256 over the canonical form with every
    `uid`/`gid` left out (the staged copy and the template have different owners).
  - `pub fn secret_looking(name: &str, bytes: &[u8]) -> bool`. True for:
    - any file containing `-----BEGIN` followed on the same line by `PRIVATE KEY-----`;
    - `-----BEGIN PGP PRIVATE KEY BLOCK-----`;
    - a file named `hosts.yml` containing `oauth_token:`;
    - a file named `.credentials.json`.

    The patterns are listed in a constant with this comment.
  - `pub fn collect_tree(root: &Path) -> Result<Fingerprint, Vec<String>>`: the same walk over any
    folder, used by Task 6 for the staged copy.
  - The root step's call to `collect` (`src/service/root_step.rs`) passes `cfg.template_dir()`
    (Task 2) as `template`, and an empty `repositories`, so the build stays green.

- [ ] **Step 1: Tests.**
  - `whole_template_walked` (a `.bashrc` and `.ssh/config` in the template are keys);
  - `template_git_config_allow_list` (`.gitconfig` and `.config/git/config` in the template use the
    3b allow list);
  - `claude_json_fingerprinted_as_is` (a change to any key, `numStartups` included, is a change);
  - `secret_looking_refused` (each pattern → error naming the file, **the error does not contain
    the file's bytes**);
  - `content_hash_ignores_owner`;
  - `content_hash_sees_mode_and_content`;
  - `real_home_not_read` (`Sources` has no home; the removed `HOME_ITEMS`, projection and volatile
    list are gone, and their tests are deleted or rewritten for the template).
- [ ] **Step 2–4:** fail, implement, pass. Delete `HOME_ITEMS`, the `~/.claude.json` projection
  and its key list.
- [ ] **Step 5: Commit.** `Fingerprint: the whole template instead of the real home; secret-looking files refused`.

---

### Task 4: Git repositories in the persistent folders

**Files:** Modify `src/fingerprint.rs`. Create `src/service/repos.rs`. Tests `tests/fingerprint.rs`
and `tests/repos.rs`.

**Interfaces:**
- Consumes: Task 2 `Home.binds`; Task 3 `Sources.repositories`.
- Produces:
  - `pub fn find_repositories(binds: &[PathBuf], skip: &[PathBuf] /*checkout, worktrees*/) -> Result<Vec<PathBuf>, Vec<String>>`
    in `src/service/repos.rs`:
    - it searches each bind to depth 3 below it, without following links;
    - a folder holding a `.git` **folder** is a repository;
    - a `.git` that is a file or a link outside the worktrees folder is an error;
    - the checkout and the worktrees folder are skipped (fingerprinted as 3b does);
    - an unreadable folder is an error;
    - the result is sorted.
  - In `collect`, each repository's `.git` is fingerprinted with the **main-checkout rules** of 3b
    (config allow list, hooks, `commondir` refused, `config.worktree`, its `worktrees/` admin
    folders).
  - The root step fills `Sources.repositories` with `find_repositories(&cfg.home.binds, &[checkout, worktrees])`.
    Its errors join the fingerprint's errors (a refusal).

- [ ] **Step 1: Tests.**
  - `repositories_found_to_depth_3`;
  - `depth_4_not_searched`, with the limit stated in the doc;
  - `checkout_and_worktrees_skipped`;
  - `git_file_outside_worktrees_refused`;
  - `link_not_followed`;
  - `unreadable_folder_refused`;
  - `repo_hook_fingerprinted` (`repo:Projects/x/.git/hooks/pre-commit`);
  - `repo_config_allow_list`;
  - `new_repository_in_binds_refused` (Review Focus 1): a new repository with a hook appears
    between two collections, `compare` names it as added, and the existing `decide` refuses it.
- [ ] **Step 2–4:** fail, implement, pass.
- [ ] **Step 5: Commit.** `Root step: every git repository in the persistent folders is fingerprinted`.

---

### Task 5: Instruction files, judged as the session sees them

**Files:** Modify `src/service/above.rs`. Test `tests/root_step.rs` (rows).

**Interfaces:**
- Produces: `pub fn instruction_files_above(checkout: &Path, worktrees: &Path, home: &Path, template: &Path, stop_at: &Path) -> Result<Vec<PathBuf>, Vec<String>>`.
  - For each ancestor of the checkout between the home (inclusive) and the checkout (exclusive),
    it checks both the real folder (when it is inside a bind) and the template's folder at the
    same relative path, for `CLAUDE.md`, `CLAUDE.local.md`, `AGENTS.md` and `.claude`. At the
    template's top, `.claude` is the configuration and is not counted.
  - Folders above the home and the worktrees folder are checked as in 3b.
  - **Anything in the template at a bind's mount point** (or below it) is an error naming it.

- [ ] **Step 1: Tests.**
  - `template_projects_claude_md_refused` (`<template>/Projects/CLAUDE.md` with checkout
    `~/Projects/x`);
  - `template_top_claude_md_refused`;
  - `template_top_dot_claude_allowed`;
  - `real_bind_level_checked` (`~/Projects/AGENTS.md` real → refused);
  - `template_content_at_mount_point_refused`;
  - the 3b rows still pass, adjusted to the new signature.
- [ ] **Step 2–4:** fail, implement, pass.
- [ ] **Step 5: Commit.** `Root step: instruction files in the template and the persistent folders above the checkout`.

---

### Task 6: The root step: baseline format 2, the staged install

**Files:** Modify `src/service/root_step.rs`, `src/state/mod.rs`. Test `tests/root_step.rs`.

**Interfaces:**
- Consumes: Tasks 2–5.
- Produces:
  - `pub struct AcceptRequest { pub nonce: String, pub staged: Option<String> }` and
    `pub fn read_accept_request(path: &Path) -> Result<Option<AcceptRequest>, String>` in
    `src/state/mod.rs`. Same open rules as 3b's `read_accept_nonce`, which it replaces. At most
    256 bytes; exactly one or two lines as in the Global Constraints.
  - `Baseline { format: 2, fingerprint, nonce }`. A format-1 file is refused with the exact
    message in the Global Constraints.
  - `RootInputs.request: Result<Option<AcceptRequest>, String>`.
  - `RootInputs.staged: Option<Result<Fingerprint, Vec<String>>>`: the staged copy's fingerprint
    when the request names one.
  - `RootDecision::Accept { nonce, paths, new, install: bool }`.
  - `pub fn install_template(staged: &Path, templates_root: &Path, build: &str) -> Result<(), String>`:
    1. copy the staged copy to `<templates_root>/.<build>.new-<32 hex>`, root-owned, with modes
       normalised (folders `0755`; files `0755` if any execute bit, else `0644`) and links kept
       as links;
    2. `renameat2(RENAME_EXCHANGE)` it with `<build>`;
    3. remove the old tree.

    With no template yet, it renames into place.
- **The decision**, in 3b's order, with these changes:
  - a request with `staged` must have a staged copy whose `content_hash` equals the line;
    otherwise it is refused ("the staged copy changed after accept config");
  - the staged copy must pass Task 3's and Task 5's template checks;
  - the `paths` are `compare(baseline, new)` over the **whole** new fingerprint, so a direct
    edit is named too.
- **Order on accept:**
  1. install the template;
  2. collect again;
  3. write the baseline;
  4. print the line.

  A crash after 1 leaves a template that differs from the baseline, so the next session is
  refused. It is never accepted silently.

- [ ] **Step 1: Tests.**
  - `request_with_staged_parsed`;
  - `request_third_line_refused`;
  - `format_1_baseline_refused_with_message`;
  - `staged_install_accepted`: the template replaced, the baseline written, the paths listing the
    staged change;
  - `staged_copy_changed_after_accept_refused` (Review Focus 2);
  - `staged_copy_with_secret_refused`;
  - `nonce_only_accepts_template_as_is`;
  - `direct_template_edit_refused_then_named_on_accept`;
  - `crash_after_swap_refused_next_time` (Review Focus 3): simulate by swapping without writing
    the baseline, then decide → refused;
  - `install_modes_normalised`;
  - the 3b rows still pass.
- [ ] **Step 2–4:** fail, implement, pass. `nix` gains `renameat2` if needed.
- [ ] **Step 5: Commit.** `Root step: baseline format 2, and the staged template installed on accept`.

---

### Task 7: `stage config` and `accept config`, and the driver's side

**Files:**
- Create `src/commands/stage.rs`.
- Modify `src/commands/accept.rs`, `src/cli.rs`, `src/main.rs`, `src/driver/mod.rs`.
- Test `tests/accept.rs` and `tests/driver_loop.rs` (rows).

**Interfaces:**
- Consumes: Task 3's `collect_tree`, `content_hash` and `secret_looking`; Task 6's
  `AcceptRequest`; Task 2's `home_next` and `template_dir`.
- Produces:
  - **`factoryctl stage config <build>`** (`StageMode::Config(BuildArg)`):
    - run as the driver user;
    - refuses when `home-next` exists ("a staged copy already exists: edit it, or remove it");
    - copies the template into `home-next` (driver `0700`) without following links;
    - with no template, creates an empty folder and prints that it did.
  - **`accept config`:**
    - **with `home-next`:** collects it; refuses secret-looking files, git configs outside the
      allow list and content at mount points, naming files only; prints the file-by-file
      differences against the template (added, removed, changed; content diff for text files,
      "binary" otherwise); asks `Accept these changes? [y/N]` on a terminal, or with `--yes`
      refuses without one; writes the two-line request.
    - **without `home-next`:** as 3b: the nonce line only, with a message saying the template is
      accepted as it is.
  - **The driver**, after an accepted line for its request with `staged`, removes `home-next`.
    A failed removal is noted in the log, not a failure.

- [ ] **Step 1: Tests.**
  - `stage_copies_template`;
  - `stage_refuses_existing_copy`;
  - `stage_without_template_creates_empty`;
  - `accept_shows_differences`;
  - `accept_refuses_secret` (`secret_never_printed`: the key's bytes are absent from stdout,
    stderr and the event log);
  - `accept_refuses_disallowed_git_key`;
  - `accept_needs_confirmation` (no terminal and no `--yes` → refused, nothing written);
  - `accept_writes_staged_hash`;
  - `accept_without_staged_copy_nonce_only`;
  - `driver_removes_staged_copy_after_install`;
  - `stage_and_accept_require_driver_user`.
- [ ] **Step 2–4:** fail, implement, pass.
- [ ] **Step 5: Commit.** `Commands: stage config, and accept config for a staged template`.

---

### Task 8: The wrapper: the home, the credentials, the tools

**Files:** Modify `src/service/wrapper.rs`. Test `tests/wrapper.rs`.

**Interfaces:**
- Consumes: Task 2's paths; the tool paths and credential names in the Global Constraints.
- Produces:
  - `pub fn fill_home(template: &Path, home: &Path) -> Result<(), String>`:
    - copies without following links, keeping modes and links;
    - refuses a link whose text leaves the template (3b's rule);
    - refuses anything at a bind mount point.
  - `pub fn place_credentials(dir: &Path /*$CREDENTIALS_DIRECTORY*/, home: &Path) -> Result<SessionEnv, String>`:
    - `ssh-<alias>` → `~/.ssh/<alias>`, `0600`;
    - `signing-key` → imported with `/usr/bin/gpg --batch --import` into `~/.gnupg` (`0700`);
    - returns `SessionEnv { claude_token: String, gh_token: String }`;
    - a missing `claude-token` or `gh-token` is a refusal;
    - **no error message quotes a credential's content**.
  - `pub fn check_tool(path: &Path) -> Result<(), String>`: the file and its folder are
    root-owned and not group- or other-writable.
  - **The order** in `wrapper()`:
    1. the request;
    2. the checks;
    3. `fill_home`;
    4. `place_credentials`;
    5. `check_tool` for each tool;
    6. housekeeping (`/usr/bin/git`);
    7. `claude` at `/usr/local/bin/claude`, with `CLAUDE_CODE_OAUTH_TOKEN` and `GH_TOKEN` added
       to its environment and `PATH=/usr/local/bin:/usr/bin`.
  - **`doctor`** gets steps 3–5 too, then its checks through the same absolute paths. The pass
    rules for `claude auth status` with the token, and `gh auth status` with `GH_TOKEN`, are
    marked *to verify* in comments; Task 10 checks them.

- [ ] **Step 1: Tests.**
  - `fill_home_copies_template`;
  - `fill_home_refuses_escaping_link`;
  - `fill_home_refuses_mount_point_content`;
  - `ssh_keys_placed_0600`;
  - `tokens_in_claude_env_only_after_checks`;
  - `missing_claude_token_refused`;
  - `credentials_never_logged` (Review Focus 5): every refusal and output line is free of the
    test token's bytes;
  - `writable_tool_refused` (Review Focus 4): a tool or its folder writable by group → refused,
    nothing run;
  - `claude_run_by_absolute_path`;
  - `path_is_system_only`;
  - `doctor_gets_the_same_home`;
  - the 3b rows still pass.
- [ ] **Step 2–4:** fail, implement, pass. Tests use 3b's seams: a fake `Runner`, a temp
  template, a temp credentials folder, and a tool-path parameter on `WrapperEnv`.
- [ ] **Step 5: Commit.** `Wrapper: the session's home from the template, its credentials, and tools by absolute path`.

---

### Task 9: The units

**Files:** Modify `src/units.rs` and `packaging/systemd/factoryctl-session@.service.in`. Test
`tests/units.rs`.

**Interfaces:**
- Consumes: Task 1's recorded facts; Task 2's `Home`.
- Produces: `pub fn render_service(cfg: &BuildConfig, home: &Path, uid: u32, gid: u32, credentials: &[String] /*ids*/) -> Result<String, UnitError>`.
  The template gains:
  - `TemporaryFileSystem=@HOME@:mode=0700,uid=@UID@,gid=@GID@`;
  - one `BindPaths=` per bind;
  - one `BindReadOnlyPaths=<source>:<target>` per read-only bind;
  - one `LoadCredential=<id>:<path>` per credential, or the folder form if Task 1 proved it;
  - `Environment=PATH=/usr/local/bin:/usr/bin`;
  - `ReadWritePaths=` one per bind, replacing the whole home.

  Every rendered value passes 3b's checks. Credential ids match `[a-z0-9-]+`. Sources are
  absolute and clean.
- [ ] **Step 1: Tests.**
  - `service_unit_exact` (the full text for the fixture);
  - `render_refuses_bad_bind`;
  - `render_refuses_bad_credential_id`;
  - `no_home_local_bin_in_path`.
- [ ] **Step 2–4:** fail, implement, pass.
- [ ] **Step 5: Commit.** `Units: the per-session home, the binds and the credentials`.

---

### Task 10: The container test, end to end

**Files:** Modify `tests/container/` (`Dockerfile`, `run.sh`, `README.md`). Append to
`reference/systemd-notes.md`.

- [ ] **Step 1: Rows.** The spec's container test, rows 1–12. Row 13, a real `claude` with a real
  token, is the owner's to run and stays *to verify*; the script supports it behind
  `FACTORYCTL_REAL_TOKEN=<path>` and never logs the token. Set up:
  - a template;
  - a credentials folder with a dummy token and key;
  - a pre-filled read-only cache;
  - `binds = ["~/Projects"]` holding the checkout and a second repository;
  - a root-owned stub `claude`;
  - `gpg` installed.
- [ ] **Step 2: Run.** Every row PASS. Rows that show the code wrong go back to the owning task's
  fix. Do not change a row to pass.
- [ ] **Step 3: Record.** A dated section with the counts, the versions and any fact observed.
- [ ] **Step 4: Commit.** `Tests: the per-session home under systemd, end to end`, and
  `Reference: …` separately.

---

### Task 11: Docs and the carried notes

**Files:**
- Modify `docs/04-commands.md`, `docs/05-configuration.md`, `docs/06-safety.md`,
  `docs/07-build-server.md` and `docs/10-open-questions.md`.
- Modify `CLAUDE.md`.
- Create `TODO/2026-11-<day>-plan-3c-carried.md`.

- [ ] **Step 1: Edits, from the spec's "Docs to change".**
  - Question 28 answered: closed except cron and `at`, which stay in plan 4.
  - A new Open question on network egress, with the owner's 2026-11-24 note: not in 3c; an
    allow-listing proxy or a local feed are the candidates.
  - The 3b `~/.claude.json` "to verify" row closed as no longer needed.
  - New "to verify" rows: the token's validity; NuGet's fallback-folder setting's name;
    `claude auth status` and `gh auth status` pass rules with tokens; where the native installer
    puts `claude` for a root-owned install.
  - Every link and anchor checked.
- [ ] **Step 2: Carried note.** What 3c leaves for plan 4:
  - deny cron and `at`;
  - `init`/`setup` creating the template, the credentials folder, the pre-filled cache and the
    root-owned `claude`;
  - `doctor`'s real-home warning and token expiry;
  - the 3b carried items still open.

  In CLAUDE.md, plan 3c's row reads "built, reviewed; PR not yet opened".
- [ ] **Step 3: Commit.** `Docs: what plan 3c built` and `TODO and CLAUDE.md: plan 3c built`.
