# Plan 5: the `.deb` and the packages repository — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** a tag `vX.Y.Z` on `main` releases factoryctl as a signed, installable `.deb`. Servers get
it from `https://packages.consultologist.ai` with `apt install factoryctl`, and later releases with
`apt upgrade`.

**Architecture:**
- **factoryctl** builds the `.deb` with `cargo-deb`. It installs:
  - the binary;
  - the driver's user unit;
  - man pages generated from the `clap` definitions;
  - a `sysusers.d` file for the `factoryctl-drivers` group and a `tmpfiles.d` file for the
    package's folders, both applied by `postinst`.
- **CI builds and installs the package on every pull request,** in a fresh `ubuntu:26.04`.
- **A release workflow runs on a tag.** It attaches the `.deb`, the plain binary and `SHA256SUMS`
  to the GitHub release, and holds no signing key.
- **A separate public repository, `Consultologist/packages`,** owns the apt repository:
  - **What it holds:** the domain, the Pages site, the apt signing key, and the one publishing
    workflow.
  - **How it publishes:** it fetches each listed project's releases, checks them, rebuilds the
    signed index with `reprepro`, and deploys Pages.

**Tech Stack:** Rust 1.99+, `cargo-deb` 3.8.0 (installed in CI, not a dependency), `clap_mangen` 0.3
(a **dev-dependency**, the owner's choice of 2026-11-26), systemd-sysusers and systemd-tmpfiles,
GitHub Actions, `reprepro`, `gpg`.

**Spec:** [docs/08-distribution.md](../../08-distribution.md), as changed by the owner's decisions
of 2026-11-28. Also the 4d design's "For plan 5" section
([2026-11-26-4d-settle-design.md](../specs/2026-11-26-4d-settle-design.md#for-plan-5-recorded-here-built-there)),
and `TODO/2026-11-27-plan-4d-carried.md`.

## Global Constraints

- CLAUDE.md's rules hold.
  - Before every commit: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` with and
    without `--features panic-test`, `cargo test`, `cargo test --features panic-test`.
  - Commits are signed (`--gpg-sign=<owner key id>`, the id given in the dispatch), with no AI
    attribution, and never amended.
- Every action is pinned to a full commit SHA, GitHub-owned actions only. Use exactly these:
  - `actions/checkout@11d5960a326750d5838078e36cf38b85af677262` (v4.4.0, as `ci.yml` has);
  - `actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9` (v7.0.2);
  - `actions/upload-pages-artifact@fc324d3547104276b827a68afc52ff2a11cc49c9` (v5.0.0);
  - `actions/deploy-pages@368f82528645a54fb793d4d04e342629a3f51346` (v5.0.1).
- `cargo-deb` is installed in CI as `cargo install cargo-deb --version 3.8.0 --locked`. No new
  runtime dependency.
- The licence is `AGPL-3.0-or-later` (the owner, 2026-11-28). `LICENSE` already holds the text.
- The domain is `packages.consultologist.ai` (the owner, 2026-11-28). It replaces the first
  proposal, an `apt.` subdomain, everywhere.
- Public-safe:
  - no key ids, fingerprints, server addresses or personal emails in any file;
  - the apt key's public half is published as a file, never its id in text;
  - the maintainer field is `Consultologist <noreply@consultologist.ai>`, a role address
    (*to confirm* with the owner at review).
- "Facts, not guesses": behaviour of apt, dpkg, systemd and GitHub that the plan relies on is
  confirmed by the package test or the docs, with the version, or marked *to verify*.

## Decisions (the owner)

1. `.deb` built with `cargo-deb`, published as an apt repository on GitHub Pages (docs/08,
   **Decided**).
2. The domain is `packages.consultologist.ai`.
3. A separate public `Consultologist/packages` repository (MIT) owns the apt repository. It
   **fetches** releases; projects hold no signing key and no write access to it.
4. factoryctl is public, under `AGPL-3.0-or-later`.
5. Man pages are generated with `clap_mangen`, so they cannot drift from `--help`. A test fails
   when a subcommand has no page.
6. The package does what it owns: the `factoryctl-drivers` group, the folders, and the files in
   place. Accounts, credentials and enabling units stay the admin's steps (`init`, `setup`).
7. Versions are semantic, and tags are the owner's.
8. **Shell completions now** (the owner, 2026-11-28), generated with `clap_complete`, a second
   dev-dependency, for bash, zsh and fish.
9. **The maintainer field** is `Consultologist <noreply@consultologist.ai>` (the owner,
   2026-11-28).
10. **The folders:**
    - `/etc/factoryctl`, `/etc/factoryctl/builds` and `/var/lib/factoryctl` are **shipped in the
      `.deb`**, as `dpkg`'s own folders.
    - The credentials folder is made by a creation-only `tmpfiles.d` line, never changed after.
11. **The session units' templates stay compiled into the binary.** A byte-identical reference
    copy is shipped under `/usr/share/doc/factoryctl/examples/`.
12. **Purge:**
    - Removing the package keeps the admin's data by default.
    - On purge, `postrm` prints what it kept and how to remove it.
    - A debconf question offers to remove it all.
13. **Publishing runs daily and on demand** (option A), with no signal from factoryctl. A
    revisit of the signal (option B) goes in `TODO/v2/`.

## Rulings (the planner's, for the owner to check)

- **R1. The group comes from a `sysusers.d` file** (`/usr/lib/sysusers.d/factoryctl.conf`,
  `g factoryctl-drivers -`). `postinst` applies it as debhelper's snippet does, then the
  `tmpfiles.d` line. cargo-deb's `systemd-units` table is not used: it also enables and starts
  units, which stays the admin's step.
- **R2. The folders:**
  - **Shipped in the `.deb`:** `/etc/factoryctl` and `/etc/factoryctl/builds`, both `0755
    root:root`, and `/var/lib/factoryctl`, `0700 root:root`. `dpkg -S` names them as the
    package's. A purge removes them only if they're empty, which they never are once a build
    exists.
  - **One `tmpfiles.d` line** (`/usr/lib/tmpfiles.d/factoryctl.conf`):
    `d /etc/factoryctl/credentials :0710 root :factoryctl-drivers -`.
    - The `:` limits the mode and group to creation, so an existing folder, such as an old `0700`
      one, is never widened. That is still `init credentials`' job, after its entry check (plan
      4d, Task 3).
    - It is not shipped in the `.deb`: its group would have to exist before unpacking, and `dpkg`
      might re-apply its mode on upgrade.
  - **What `dpkg` does to a shipped folder's mode on upgrade** is *to verify*. Task 3 records it
    (`upgrade_folder_modes`).
  - `init credentials` keeps making the per-build folders.
- **R3. The templates' reference copy:**
  - `packaging/systemd/factoryctl-session@.socket.in` and `@.service.in` are shipped as
    `/usr/share/doc/factoryctl/examples/` files, marked in a `README` there as reference copies
    that `init units` does not read.
  - The driver's user unit goes to `/usr/lib/systemd/user/factoryctl-driver@.service`, as docs/04
    says.
  - docs/08's `/usr/share/factoryctl/` templates line is corrected.
- **R4. Purge:**
  - **`postrm purge`:** it prints, on standard output (apt shows maintainer scripts' output during
    `apt purge`):
    ```
    factoryctl: kept /etc/factoryctl, /var/lib/factoryctl and the group factoryctl-drivers.
    To remove them: sudo rm -r /etc/factoryctl /var/lib/factoryctl && sudo groupdel factoryctl-drivers
    ```
  - **The debconf question first** (template `factoryctl/purge-data`, type boolean, default
    `false`, priority `high`). Its text lists the paths and says it deletes the build configs, the
    tokens and keys, and the baselines, and that the rendered units in `/etc/systemd/system/`, the
    accounts and the driver's state are not touched.
    - **If yes:** if a `factoryctl run` process is running, it removes nothing and says so.
      Otherwise it removes `/etc/factoryctl` and `/var/lib/factoryctl`, deletes the group, and
      prints what it removed.
    - **If no, or with no terminal** (`DEBIAN_FRONTEND=noninteractive`): the kept-message above.
  - **The flag is reset** (`db_fset factoryctl/purge-data seen false`), so the question is asked
    at every purge.
  - **Whether cargo-deb ships a `templates` file** from `maintainer-scripts/` is *to verify* in
    Task 2. If it doesn't, the file is added as a control-area asset by cargo-deb's own means, or
    the task reports DONE_WITH_CONCERNS.
- **R5. Publishing runs every day and on demand** (decision 13): a `workflow_dispatch` and a daily
  `schedule`. After a tag, the owner runs `gh workflow run publish --repo
  Consultologist/packages`, or waits for the daily run. `TODO/v2/release-signal.md` records option
  B for later:
  - a `repository_dispatch` from factoryctl's release;
  - the token it needs ("Contents: write" on `packages`, stored in factoryctl), and what a leak
    allows;
  - a GitHub App as the tighter form.
- **R6. The publishing workflow checks everything it fetches:**
  - Each listed project is fetched with its allowed package names. A `.deb` whose `Package:` field
    is not on that project's list is refused.
  - So is any file whose checksum is not in the release's `SHA256SUMS`.
  - Draft and pre-release releases are ignored.
  - Any refusal fails the whole run, so the live site is never replaced with a partial one.
  - The index is rebuilt from nothing on every run, from every release.
- **R7. The apt key** is RSA 4096 with SHA-512 digests and a two-year expiry, signing only.
  - apt on Ubuntu 26.04 (3.2.1) depends on `gpgv` and asserts `>=rsa2048,ed25519,ed448`.
  - The public half is published unarmored as `key.gpg`, for `signed-by=…/consultologist.gpg`.
- **R8. The release refuses before making anything** when the tag is not `v<Cargo.toml version>`,
  or when the tagged commit is not on `main`. It makes a draft, uploads every asset, then
  publishes, because immutable releases accept no assets later.
- **R9. Assets:** `factoryctl_<version>-1_amd64.deb` (cargo-deb's name), `factoryctl-<version>-x86_64-linux`
  (the stripped binary) and `SHA256SUMS`. No arm64 (docs/08: only if an ARM server is ever used).
- **R10. Completions:**
  - Generated at package build by `cargo run --example completions -- target/completions`, with
    `clap_complete` (`Shell::Bash`, `Zsh`, `Fish`), from `cli::command()`.
  - The hidden `session` and `guard` are left out.
  - Installed to `/usr/share/bash-completion/completions/factoryctl`,
    `/usr/share/zsh/vendor-completions/_factoryctl` and
    `/usr/share/fish/vendor_completions.d/factoryctl.fish`.
- **R11. `setup` gains a first step, "factoryctl itself".** It prints adding GitHub's apt
  repository for `gh` (from cli.github.com's instructions, quoted with the date checked) and then
  the three lines for this repository. "The accounts" says the package has already made the group.

## Review Focus

1. **An upgrade over an existing install** keeps the build configs, the baselines and the group's
   members. `postinst` run twice changes nothing. *Test:* Task 3's `upgrade_keeps_state`.
2. **A `factoryctl-drivers` group made earlier** by `init accounts`, perhaps with a non-system gid,
   is kept as it is: sysusers never changes an existing group. *Test:* Task 3's `existing_group_kept`.
3. **A tag that doesn't match** `Cargo.toml`, or isn't on `main`, makes no release at all. *Test:*
   Task 5's check script, run against both cases.
4. **A fetched release with a wrong checksum, or another project's package name,** fails the
   publish run before Pages is touched. *Test:* Task 6's `rejects_bad_checksum`,
   `rejects_foreign_package`.
5. **Removing or purging the package without saying yes** keeps `/etc/factoryctl`,
   `/var/lib/factoryctl` and the group. Saying yes removes them, but not while a build runs.
   *Test:* Task 3's `remove_and_purge_keep_state`, `purge_yes_removes`, `purge_yes_refused_while_running`.

---

### Task 1: The CLI in the library, the man pages and the completions

**Files:**
- Modify: `src/lib.rs` (`pub mod cli;`), move `src/cli.rs` to the library (its one
  `factoryctl::commands` import becomes `crate::commands`), `src/main.rs` (`use factoryctl::cli::…`)
- Modify: `Cargo.toml` (`[dev-dependencies] clap_mangen = "0.3"`, `clap_complete = "4"`)
- Create: `examples/completions.rs` (R10)
- Create: `src/man.rs` (the hand-written sections), `examples/mangen/main.rs` and
  `examples/mangen/pages.rs` (the page writer, shared with the test, so the library needs no
  `clap_mangen`)
- Test: `tests/man.rs`

**Interfaces:**
- Produces:
  - `pub fn factoryctl::cli::command() -> clap::Command` (`<Cli as clap::CommandFactory>::command()`);
  - `pub fn factoryctl::man::extra_sections() -> &'static str` (roff for COMMANDS RUN BY OTHER
    PROGRAMS, EXIT STATUS, FILES, ENVIRONMENT, SEE ALSO);
  - `fn write_pages(dir: &Path) -> io::Result<Vec<PathBuf>>` in `examples/mangen/pages.rs`. It
    writes `factoryctl.1`, `factoryctl-<sub>.1` for every non-hidden top-level subcommand
    (`factoryctl-stop.1`, `factoryctl-init.1`, …), and `factoryctl-<sub>-<mode>.1` for each mode.
  - `cargo run --example mangen -- <out_dir>` calls it.

- [ ] **Step 1: Write the failing tests** in `tests/man.rs`. The test file includes the writer with
  `#[path = "../examples/mangen/pages.rs"] mod pages;`, and each test renders into a tempdir with
  `pages::write_pages`:
  - `every_subcommand_has_a_page`: one page for each non-hidden name in
    `cli::command().get_subcommands()`, and for each of their non-hidden subcommands; `session` and
    `guard` (hidden) get none.
  - `top_page_has_the_extra_sections`: `factoryctl.1` contains `.SH "EXIT STATUS"`, `.SH FILES`,
    `.SH ENVIRONMENT`, `.SH "SEE ALSO"`; EXIT STATUS lists 0, 1, 2, 3, 4, 5 with docs/04's meanings;
    FILES names `/etc/factoryctl/builds/<build>.toml`, `/etc/factoryctl/credentials/`,
    `/var/lib/factoryctl/`; ENVIRONMENT names `NO_COLOR`.
  - `top_page_names_the_hidden_commands`: `factoryctl.1` contains `.SH "COMMANDS RUN BY OTHER
    PROGRAMS"`, which names `session` (run by systemd, for each connection to a build's session
    socket) and `guard` (run by Claude Code, from the managed settings, before every tool call),
    says neither is run by hand, and points to docs/04. No page of their own exists, and the
    completions still leave them out.
  - `pages_carry_the_about_text`: `factoryctl-stop-abort.1` contains `stop abort`'s `about` text.
  - `completions_name_every_command` (in `tests/completions.rs`, through `clap_complete::generate`
    into a buffer for each of bash, zsh and fish): each output names every non-hidden subcommand
    and mode (`abort`, `claude-version`, `runbook`, …), and none names `session` or `guard`.
- [ ] **Step 2: Run** `cargo test --test man`: it fails (no `factoryctl::cli`).
- [ ] **Step 3: Implement.**
  - Move `cli` into the library.
  - `write_pages` iterates subcommands with `clap_mangen::Man`. Each page is rendered section by
    section (`render_title`, `render_name_section`, `render_synopsis_section`,
    `render_description_section`, `render_options_section`, `render_subcommands_section`). The top
    page then gets `factoryctl::man::extra_sections()`. Every page ends with
    `render_version_section`.
  - Page names follow `factoryctl-<sub>[-<mode>].1`.
  - Only `cli` and `man::extra_sections()` are in `src/`.
- [ ] **Step 4: Run** the four CI commands: pass. Also `cargo run --example mangen -- /tmp/m && man
  -l /tmp/m/factoryctl.1 | head` renders.
- [ ] **Step 5: Commit** in two: `man: pages generated from the clap definitions, with exit codes,
  files and environment`, then `completions: bash, zsh and fish from the clap definitions`.

### Task 2: The package's files and metadata

**Files:**
- Modify: `Cargo.toml` (`license = "AGPL-3.0-or-later"`, `description`, `repository`,
  `homepage`, `[package.metadata.deb]`)
- Create: `packaging/sysusers.d/factoryctl.conf`, `packaging/tmpfiles.d/factoryctl.conf`,
  `packaging/debian/postinst`, `packaging/debian/postrm`, `packaging/debian/templates` (R4),
  `packaging/examples/README` (R3)
- Test: `tests/packaging.rs` (reads the files; no dpkg)

**Interfaces:**
- Consumes: Task 1's pages and completions, written by `cargo run --example mangen -- target/man`
  and `cargo run --example completions -- target/completions` before `cargo deb`.
- Produces: `cargo deb --no-build --locked -o target/debian/` (after `cargo build --release
  --locked` and the mangen run) gives `target/debian/factoryctl_<version>-1_amd64.deb`.

- [ ] **Step 1: Write the failing tests** in `tests/packaging.rs`:
  - `sysusers_makes_only_the_group`: the file has exactly one non-comment line,
    `g factoryctl-drivers -`.
  - `tmpfiles_line`: exactly one non-comment line,
    `d /etc/factoryctl/credentials :0710 root :factoryctl-drivers -` (R2).
  - `postinst_applies_both`: `packaging/debian/postinst` starts `#!/bin/sh`, has `set -e`, and on
    `configure` runs `systemd-sysusers factoryctl.conf`, then `systemd-tmpfiles --create
    factoryctl.conf`, each guarded as debhelper's snippets are (the group first).
  - `postrm_purge_only`: `postrm` acts only on `purge`. It sources
    `/usr/share/debconf/confmodule` when present, resets `seen`, asks `factoryctl/purge-data`,
    and on `true` checks `pgrep -x factoryctl` with a `run` argument before removing (R4). It
    contains the exact kept-message of R4.
  - `debconf_template`: `templates` defines `factoryctl/purge-data`, `Type: boolean`,
    `Default: false`, and a description naming `/etc/factoryctl` and `/var/lib/factoryctl`.
  - `deb_metadata`: parsing `Cargo.toml`, `[package.metadata.deb]` has `depends = "git, gh,
    openssh-client"`, `recommends = "jq"`, `section = "admin"`, `priority = "optional"`,
    `maintainer-scripts = "packaging/debian/"`, `license-file = ["LICENSE", "0"]`, and an asset
    list with exactly these destinations and modes:
    - `target/release/factoryctl` → `usr/bin/`, 755;
    - `packaging/systemd/factoryctl-driver@.service` → `usr/lib/systemd/user/`, 644;
    - the sysusers file → `usr/lib/sysusers.d/factoryctl.conf`, 644;
    - the tmpfiles file → `usr/lib/tmpfiles.d/factoryctl.conf`, 644;
    - `target/man/*.1` → `usr/share/man/man1/`, 644;
    - `README.md`, `docs/*.md` → `usr/share/doc/factoryctl/`, 644;
    - `packaging/systemd/factoryctl-session@.socket.in`, `@.service.in` and
      `packaging/examples/README` → `usr/share/doc/factoryctl/examples/`, 644 (R3);
    - `target/completions/factoryctl.bash` → `usr/share/bash-completion/completions/factoryctl`,
      `target/completions/_factoryctl` → `usr/share/zsh/vendor-completions/`,
      `target/completions/factoryctl.fish` → `usr/share/fish/vendor_completions.d/`, 644 (R10);
    - the three shipped folders (R2), however cargo-deb expresses empty directories with modes
      (*to verify* against cargo-deb 3.8.0; if it cannot, `postinst` makes them with `install -d`
      when missing, and the task reports it).
  - `license_field`: `license = "AGPL-3.0-or-later"`.
- [ ] **Step 2: Run** `cargo test --test packaging`: fail.
- [ ] **Step 3: Implement** the files and metadata. `postinst` only acts on `configure`, then exits
  0. Use `toml` (already a dependency) in the test to read `Cargo.toml`.
- [ ] **Step 4: Run** the four CI commands: pass. Locally, if `cargo-deb` is installed: `cargo build
  --release --locked && cargo run --example mangen -- target/man && cargo run --example
  completions -- target/completions && cargo deb --no-build --locked`
  gives the `.deb`. `dpkg-deb -c` shows the six destinations, with the man pages gzipped
  (cargo-deb gzips under `usr/share/man`) and the binary stripped.
- [ ] **Step 5: Commit:** `deb: the package's files, group and folders`.

### Task 3: The package test in a fresh Ubuntu 26.04, in CI

**Files:**
- Create: `tests/package/check.sh` (runs inside the container, as root), `tests/package/run.sh`
  (local: builds the `.deb`, then `docker run --rm -v … ubuntu:26.04 /work/check.sh`),
  `tests/package/README.md`
- Modify: `.github/workflows/ci.yml` (a second job, `package`)

**Interfaces:**
- Consumes: Task 2's build commands.
- Produces: a `package` CI job that fails when any row fails. It uploads the `.deb` as an artifact
  named `deb`, with `actions/upload-artifact`.

- [ ] **Step 1: Write `check.sh`.** It runs `apt-get update` and installs `gh git openssh-client
  lintian man-db` from the archive (gh 2.46 in resolute). Each row prints `PASS <name>` or
  `FAIL <name>: <why>`; the script exits 1 on any failure. The rows:
  - `installs`: `apt-get install -y ./factoryctl_*.deb` succeeds.
  - `binary`: `/usr/bin/factoryctl` is root's, `0755`, and `factoryctl version` prints the
    package's version.
  - `group`: `getent group factoryctl-drivers` exists, with a gid below 1000.
  - `folders`: `/etc/factoryctl` and `/etc/factoryctl/builds` are `0755 root:root`;
    `/var/lib/factoryctl` is `0700 root:root`; `/etc/factoryctl/credentials` does not exist.
  - `driver_unit`: `/usr/lib/systemd/user/factoryctl-driver@.service` exists, `0644 root:root`,
    and holds `ExecStart=/usr/bin/factoryctl run foreground %i` and `KillMode=mixed`. (A real user
    manager is not in the container; the unit's runtime behaviour was tested in plan 4d.)
  - `man`: `man -w factoryctl` and `man -w factoryctl-stop-abort` find gzipped pages, and
    `man factoryctl | grep -q 'EXIT STATUS'`.
  - `lintian`: `lintian --fail-on error` on the `.deb`. Warnings are printed, not failed.
  - `examples_match`: each file in `/usr/share/doc/factoryctl/examples/` equals its source in
    `packaging/systemd/` (`cmp`), so the reference copies are the compiled-in templates (R3).
  - `completions`: the three completion files exist; `bash -c 'source
    /usr/share/bash-completion/completions/factoryctl && complete -p factoryctl'` succeeds.
  - `upgrade_folder_modes`: `chmod 0750 /etc/factoryctl/builds`, reinstall, then record the mode.
    It passes either way and prints whether `dpkg` re-applied `0755`, for docs/08 and R2.
  - `credentials_folder_created_once`: after the first install, `/etc/factoryctl/credentials` is
    `0710 root:factoryctl-drivers`; after `chmod 0700` and a reinstall plus `systemd-tmpfiles
    --create`, it is still `0700`.
  - `upgrade_keeps_state`: write `/etc/factoryctl/builds/x.toml` and `/var/lib/factoryctl/x/b`, add
    a user to the group, reinstall the same `.deb` (`apt-get install --reinstall`). All three are
    unchanged, and the folders' modes are as before.
  - `existing_group_kept`: in a second fresh container, `groupadd -g 1500 factoryctl-drivers`
    before installing; after installing, the gid is still 1500.
  - `remove_and_purge_keep_state`: `apt-get remove -y factoryctl`, then
    `DEBIAN_FRONTEND=noninteractive apt-get purge -y factoryctl`. The binary is gone;
    `/etc/factoryctl/builds/x.toml`, `/var/lib/factoryctl/x/b` and the group remain, and the output
    holds R4's kept-message.
  - `purge_yes_removes`: in a fresh container, install, write the same files, preseed `echo
    'factoryctl factoryctl/purge-data boolean true' | debconf-set-selections`, purge. The folders and
    the group are gone, and the output says what was removed.
  - `purge_yes_refused_while_running`: as above, with a process named `factoryctl` running `run`
    (a copied `/usr/bin/sleep` named `factoryctl`, argv `factoryctl run foreground x` via `exec -a`).
    Nothing is removed, and the output says why.
- [ ] **Step 2: Run** `tests/package/run.sh`: every row passes (record the count; if `docker` is
  missing, say so).
- [ ] **Step 3: The CI job.**
  - `package`, `runs-on: ubuntu-latest` (Ubuntu 26.04), needs nothing.
  - Steps: checkout; rustup stable; `cargo install cargo-deb --version 3.8.0 --locked`;
    `cargo build --release --locked`; `cargo run --example mangen -- target/man`;
    `cargo run --example completions -- target/completions`;
    `cargo deb --no-build --locked -o target/debian/`; `docker run --rm -v
    "$PWD":/work -w /work ubuntu:26.04 sh tests/package/check.sh target/debian/factoryctl_*.deb`;
    upload the `.deb` as artifact `deb`.
  - The existing `check` job is unchanged.
- [ ] **Step 4: Commit:** `ci: the .deb built and installed in a fresh Ubuntu 26.04 on every pull
  request`. The CI run on the pull request is the proof; record its result in the report after
  the push. The controller pushes the branch only when the owner asks; before that, the local run
  is the evidence.

### Task 4: `setup` names the install, and the docs

**Files:**
- Modify: `src/setup/server.rs` (a first step), `tests/setup.rs` (`all_titles_in_order`,
  `setup_without_build_lists_all_titles`), `src/setup/server.rs` "The accounts" text
- Modify: docs/08 (rewritten from the decisions), docs/02, docs/10 (question 2, Decided: the
  packages repository; question 13, Decided: `AGPL-3.0-or-later`), docs/04 (`setup`'s step table;
  the man pages), CLAUDE.md (the domain line; "Distribution"), `README.md` (install lines and the
  licence)

- [ ] **Step 1: Write the failing test** `factoryctl_step_first` in `src/setup/server.rs`'s inline
  tests:
  - the first step's title is `factoryctl itself`;
  - its commands are, in order:
    - GitHub's `gh` apt repository lines, as cli.github.com documents them (quote them from that
      page, checked on the day, with the date in a comment);
    - `curl -fsSL https://packages.consultologist.ai/key.gpg | sudo tee
      /etc/apt/keyrings/consultologist.gpg >/dev/null`;
    - `echo "deb [signed-by=/etc/apt/keyrings/consultologist.gpg]
      https://packages.consultologist.ai stable main" | sudo tee
      /etc/apt/sources.list.d/consultologist.list`;
    - `sudo apt update && sudo apt install factoryctl`;
  - its check line is `Not checked: doctor runs factoryctl itself, so it cannot run before it.`
    (`doctor` has no row for its own install).
- [ ] **Step 2: Run** the test: it fails. **Step 3: Implement**, and update the titles test.
  "The accounts" says the group already exists after the install; `init accounts` still makes it
  for a binary installed by hand.
- [ ] **Step 4: The docs.**
  - **docs/08:**
    - the pipeline picture with the two repositories;
    - the `.deb` table as built (R1–R4);
    - the release assets (R9);
    - "The apt repository" moved under "The packages repository", with R5–R7;
    - the install lines;
    - the owner's steps (Task 7's list).
  - **Everywhere:** the first proposal, an `apt.` subdomain → `packages.consultologist.ai`.
  - `grep -rn "apt\.consultologist" --exclude-dir=target .` returns nothing.
- [ ] **Step 5: Run** the four CI commands: pass. **Commit** in two: `setup: the first step installs
  factoryctl`, then `docs: the package, the packages repository, the licence`.

### Task 5: The release workflow

**Files:**
- Create: `.github/workflows/release.yml`, `scripts/release-check.sh` (the tag checks, testable on
  their own), `tests/release_check.rs` (runs the script against a throwaway git repository)

**Interfaces:**
- Consumes: Task 3's build steps (the same commands, so a release is built as CI builds).
- Produces: a published GitHub release `vX.Y.Z` with the three assets (R9).

- [ ] **Step 1: Write the failing tests** in `tests/release_check.rs`. The script takes `<tag>
  <cargo_toml> <main_ref>` and exits 0 or 1 with a sentence. Each test makes a tempdir git
  repository with a `main` branch:
  - `tag_matching_on_main_passes`;
  - `tag_not_matching_version_refused` (`v0.2.0` against `version = "0.1.0"`; the message names
    both);
  - `tag_not_on_main_refused` (the tag on a side branch);
  - `tag_without_v_refused`.
- [ ] **Step 2: Run** them: fail. **Step 3: Implement** `scripts/release-check.sh` (POSIX sh;
  reads `version` from `Cargo.toml` with `sed`, so no tool is needed; `git merge-base
  --is-ancestor`).
- [ ] **Step 4: `release.yml`.**
  - **Triggers:** `on: push: tags: ['v*']` and `workflow_dispatch` with a `dry_run` input that
    defaults to `true` and makes no release.
  - **`permissions: contents: write`,** and nothing else.
  - **Steps:**
    - checkout with `fetch-depth: 0`;
    - `scripts/release-check.sh "$GITHUB_REF_NAME" Cargo.toml origin/main`;
    - the build steps of Task 3, then the package check (the same `check.sh`);
    - copy the stripped binary as `factoryctl-<version>-x86_64-linux`;
    - `sha256sum` the two files into `SHA256SUMS`;
    - unless dry run: `gh release create "$tag" --draft --verify-tag --title "$tag"
      --generate-notes`, `gh release upload "$tag" <three files>`, then `gh release edit "$tag"
      --draft=false` (R8).
  - **No secrets** beyond `GITHUB_TOKEN`.
- [ ] **Step 5: Run** the four CI commands: pass. If `actionlint` is available (`docker run --rm -v
  "$PWD":/repo rhysd/actionlint:latest -color`), it reports nothing; otherwise say it wasn't run.
  **Commit:** `release: a tag on main builds, checks and publishes the .deb, the binary and
  SHA256SUMS`.

### Task 6: The packages repository (`Consultologist/packages`)

Work in a clone at `../packages` (the sibling of this repository), on a branch
`publish-workflow`, with a pull request there. This task's commits are signed the same way.

**Files (in `Consultologist/packages`):**
- Create: `sources.toml`, `conf/distributions.in`, `conf/options`, `scripts/publish.sh`,
  `site/index.html`, `.github/workflows/publish.yml`, `tests/publish_test.sh`, `.gitignore`
  (`/db/`, `/dists/`, `/pool/`, `/out/`)
- Modify: `README.md` (what this is, the install lines, how a project is added)

**Interfaces:**
- Consumes: Task 5's release assets on `Consultologist/factoryctl` releases.
- Produces: `https://packages.consultologist.ai/` serving `dists/stable/…`, `pool/…`, `key.gpg`,
  `index.html`.

- [ ] **Step 1: `sources.toml`:** one table per project, for example:
  ```toml
  [[source]]
  repository = "Consultologist/factoryctl"
  packages = ["factoryctl"]
  ```
  `conf/distributions.in`: `Origin: Consultologist`, `Label: Consultologist`, `Suite: stable`,
  `Codename: stable`, `Architectures: amd64`, `Components: main`, `SignWith: yes`.
- [ ] **Step 2: Write the failing test** `tests/publish_test.sh`. It runs in `ubuntu:26.04` with
  `reprepro gnupg dpkg-dev`, makes a throwaway signing key in a temp `GNUPGHOME`, and builds two
  tiny `.deb`s with `dpkg-deb --build` (`factoryctl` 0.1.0 and `other` 0.1.0). It drives
  `scripts/publish.sh --from-dir <dir>` (offline mode: releases as folders) with these cases:
  - `publishes_and_signs`: `out/dists/stable/InRelease` verifies with `gpgv` against the exported
    key, `out/key.gpg` is that key unarmored, and `Packages` lists `factoryctl`;
  - `rejects_bad_checksum`: one byte of the `.deb` changed; the run exits 1 and `out/` is not made;
  - `rejects_foreign_package`: `other_0.1.0_amd64.deb` in factoryctl's release; the run exits 1,
    naming it;
  - `skips_drafts_and_prereleases` (a folder marked `draft`, one marked `prerelease`);
  - `newest_version_indexed`: releases 0.1.0 and 0.1.1; `Packages` shows 0.1.1. This confirms
    reprepro's one-version behaviour, which the facts research left unconfirmed; record what it
    shows.
- [ ] **Step 3: Implement `scripts/publish.sh`** (bash, `set -euo pipefail`):
  - read `sources.toml` (a small `sed`/`awk` reader for the fixed shape above; refuse any other
    shape);
  - for each source, in online mode, `gh release list --repo <r> --json
    tagName,isDraft,isPrerelease` and `gh release download <tag> --repo <r> --pattern '*.deb'
    --pattern SHA256SUMS`;
  - check every `.deb` against `SHA256SUMS` and its `Package:` (`dpkg-deb -f`) against the list;
  - `reprepro -b <work> includedeb stable <deb>`, in version order;
  - `gpg --export > out/key.gpg`; copy `site/index.html`;
  - assemble `out/` (`dists/`, `pool/`, `key.gpg`, `index.html`, `CNAME` not needed with Actions
    publishing).
  - Any failure exits 1 before `out/` exists.
- [ ] **Step 4: `publish.yml`.**
  - **Triggers:** `on: workflow_dispatch` and a daily `schedule` (`cron: '17 4 * * *'`) (R5).
  - **`permissions: contents: read, pages: write, id-token: write`.**
  - **One job, `environment: github-pages`,** whose secret `APT_SIGNING_KEY` the owner adds
    (Task 7).
  - **Steps:**
    - checkout;
    - `sudo apt-get install -y reprepro`;
    - import the key into a temp `GNUPGHOME` from the secret, never echoed;
    - `scripts/publish.sh` (online, `GH_TOKEN: ${{ github.token }}` for public reads);
    - `actions/upload-pages-artifact` with `path: out`;
    - `actions/deploy-pages`.
- [ ] **Step 5: Run** `tests/publish_test.sh` in Docker: every case passes (record the count).
  **Commit:** `publish: fetch releases, check them, sign the index, deploy Pages`. Push the branch
  and open the pull request in `Consultologist/packages` only when the owner asks.

### Task 7: The owner's steps, and the record

**Files:** `TODO/2026-11-28-plan-5-carried.md` (new), `TODO/v2/release-signal.md` (new),
`tests/container/README.md` (only if a row count changed), the 4d note (tick what plan 5 did).

- [ ] **Step 1: The carried note.** It lists the owner's steps, in order:
  1. **Generate the apt key** (R7), on the laptop:
     `gpg --quick-generate-key "Consultologist packages" rsa4096 sign 2y`.
  2. **Store its private half** (`gpg --armor --export-secret-keys <id>`) as the secret
     `APT_SIGNING_KEY` of the `github-pages` environment in `Consultologist/packages`.
  3. **Restrict that environment** to the `main` branch.
  4. **Set Pages** in `Consultologist/packages` to "GitHub Actions" as its source, with the domain
     `packages.consultologist.ai` (DNS and verification are already done, 2026-11-28).
  5. **Merge both pull requests** and run "publish" once by hand, then turn on "Enforce HTTPS".
  6. **Tag `v0.1.0`** on `main` (a signed tag: `git tag -s v0.1.0`) and push it; then run
     "publish" by hand.
  7. **Install on the server** (`setup`'s first step), then run server checks 1, 3, 4 and 5 of the
     4d note, check 1 first.

  The note also lists what stays open:
  - what `upgrade_folder_modes` showed (R2);
  - apt's `gpgv`-or-`sqv`, confirmed at the first `apt update`;
  - the 4d note's open items, which this plan does not touch.
- [ ] **Step 1b: `TODO/v2/release-signal.md`** (R5): option B, a `repository_dispatch` from
  factoryctl's release to `Consultologist/packages`. It records:
  - the token it needs (a fine-grained token with "Contents: write" on `packages`, stored as a
    secret in factoryctl, with an expiry to renew);
  - what a leak allows (pushing to `packages`, whose workflow runs with the signing key);
  - the tighter form, a GitHub App;
  - when to revisit: if waiting for the daily run or running the workflow by hand gets in the way.
- [ ] **Step 2: Tick** the 4d note's lines that plan 5 closes (the `.deb`'s own steps, the man
  pages), each `Done (plan 5: Task <n>)`.
- [ ] **Step 3: Run** the four CI commands. **Commit:** `TODO: plan 5 carried; the owner's steps to
  the first release`.

---

## Self-review notes

- **Coverage:**
  - docs/08's pipeline: Tasks 2, 3, 5, 6.
  - The `.deb`'s contents: Task 2, corrected by R3.
  - CI's `.deb` build: Task 3.
  - Releases: Task 5. The apt repository: Task 6. DNS: done. The owner's steps: Task 7.
  - The 4d design's plan 5 notes: the group and folders in Task 2, man pages in Task 1, and the
    setup lines in Task 4.
  - The 4d note's server checks: Task 7, step 7.
- **Not built here:**
  - **arm64.** It costs nothing to leave out, since it can come in a minor release.
  - **The cross-repository signal (R5):** recorded in `TODO/v2/release-signal.md`.
- **Facts the plan relies on, from the 2026-11-28 research:**
  - cargo-deb 3.8.0's keys, gzipped man pages and stripping;
  - clap_mangen 0.3.4's per-section render methods;
  - the action SHAs;
  - Ubuntu 26.04 is `ubuntu-latest`, has `gh` 2.46 in its archive, and an `ubuntu:26.04` image;
  - apt 3.2.1 depends on gpgv, with its algorithm floor;
  - tmpfiles `d` re-applies modes;
  - immutable releases need draft, upload, then publish.
- **Unconfirmed, and tested rather than assumed:**
  - reprepro's one-version behaviour (Task 6's `newest_version_indexed`);
  - none else: the driver unit's runtime is plan 4d's container test, not this one.
