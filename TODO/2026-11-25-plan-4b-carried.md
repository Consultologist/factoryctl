# Carried from plan 4b (2026-11-26)

What plan 4b (`init`: `config ask|file`, `units`, `credentials`, `settings`) leaves for later
plans. Plan 4 is three plans (the owner, 2026-11-24): 4a `doctor` and `info`, 4b `init`, 4c
`setup`. Each item says where it lands. When the `factoryctl` repository is on GitHub, each item
becomes an issue there and this file is deleted. The earlier notes
([4a](2026-11-24-plan-4a-carried.md),
[3c](2026-11-24-plan-3c-carried.md), [3b](2026-11-24-plan-3b-carried.md),
[3a](2026-11-23-plan-3a-carried.md), [2](2026-11-23-plan-2-carried.md),
[1](2026-11-23-plan-1-carried.md)) still hold the items they gave `setup`, each named 4c.

## For `setup` (plan 4c)

**Decided (the owner, 2026-11-26):** `setup` **prints** these steps for the admin to run, never
performs them; `init` does not write the template, the accounts, the tokens or `/etc/gitconfig`.
What `setup` prints, in order, each step ending with the `doctor` row that confirms it:

- [x] **The accounts:** the driver user and the build user, their groups (`factoryctl-drivers`),
      the driver user's read access to the build user's checkouts (an ACL), lingering for the
      driver user.
      Done (plan 4c: steps 1 and 2, The accounts; The groups and lingering; the ACL is in step 9).
- [x] **`sudo factoryctl init config ask <build>`** (or `init config file`).
      Done (plan 4c: step 7, The build's config).
- [x] **`sudo factoryctl init credentials <build>`, then the tokens and keys** it lists: the files
      to put in the folders (`claude-token`, `gh-token`, `signing-key`, each `ssh/<alias>`), and
      the reminder that neither token may write Administration, Workflows, Secrets or Actions
      (the 4a note).
      Done (plan 4c: step 8, The credentials: tokens and keys).
- [x] **`sudo factoryctl init units <build>`, then `sudo systemctl daemon-reload` and
      `sudo systemctl enable --now factoryctl-session-<build>.socket`.**
      Done (plan 4c: step 10, The session units).
- [x] **The template:** `stage config` (empty when there is no template yet), the owner's edit,
      then `accept config`, whose checks and first baseline plan 3c built (the 3b note's first
      baseline).
      Done (plan 4c: step 13, The template, and its first baseline).
- [x] **`sudo factoryctl init settings`**, then the hook entry's `timeout` of 30 (plan 1 note).
      Done (plan 4c: step 11, The managed settings).
- [x] **The rest of Decision 1's list:**
      - `safe.bareRepository=explicit` in `/etc/gitconfig`;
      - deny cron and `at` to the build user;
      - the pre-filled caches and toolchains, and a root-owned `claude` at `/usr/local/bin/claude`
        (the 3c note);
      - no workflow grants `checks: write` (the plan 2 note);
      - `gh`'s `git_protocol ssh` (the 4a note).
      Done (plan 4c: steps 4, 5, 6, 12 and 14, and step 13 for `git_protocol ssh`).
- [x] **The runbook's names**. The skeleton stays **Open**
      and is carried in [the 4c note](2026-11-26-plan-4c-carried.md).
      Done (plan 4c: step 16, The runbook's names).

## Later

- [x] **`/etc/claude-code/managed-settings.d/` drop-ins are checked by nothing.** Claude Code may
      merge files from that folder into the managed settings, so a file there could weaken what
      `init settings` wrote (for example a `false` for the guard's hook, or an
      `enabledPlugins` entry). For `doctor` and `init settings`: fail or warn when the folder
      holds a file. How drop-ins merge, and whether they can override the single file, is *to
      verify* against Claude Code's managed-settings documentation before either is coded.
      Done (plan 4d: Task 4). `run`, `doctor` and `init settings` refuse an entry in the folder.

- [x] **The runbook skeleton** (docs/10 question 4), if it is not part of `setup`.
      Done (plan 4d: Task 8). `factoryctl runbook <build>` prints it.
- [ ] **The container test's findings** (`tests/container/`, 174 of 174 rows, 2026-11-26): none
      left open by the rows; the real-token session (row 13 of plan 3c) is still the owner's to
      run.
      Kept: see the 4d note (TODO/2026-11-27-plan-4d-carried.md). The real-token session stays the owner's.
- [ ] **Whether Claude Code rejects a whole managed-settings file over one malformed hook entry**
      (*to verify*, [guard-hook.md](../docs/guard-hook.md#merging-into-an-existing-file)): `init
      settings` keeps a hook entry it does not own as it is.
      Kept: see the 4d note (TODO/2026-11-27-plan-4d-carried.md).
- [x] **`init settings` rewrites the file with sorted keys,** so a hand-written file's first diff
      can reorder keys, reformat numbers (`1e3` becomes `1000.0`) and collapse duplicate keys. A
      form that keeps the owner's order needs a crate feature (`preserve_order`) or a new crate,
      which plan 4b did not add.
      Done (plan 4d: Task 9). `serde_json`'s `preserve_order` keeps the owner's key order; numbers may still be reformatted, which docs/05 says.
- [x] **The deferred minors of the plan 4b ledger**
      (`.superpowers/sdd/2026-11-25-4b-init/progress.md`, the lines marked "minor (deferred)").
      The final review fixed some (the choice literals, the units messages, the installed-config
      reads, `owner_keys_kept` and the mixed `"*"` entry, the terminal test for the prompt); the
      rest are listed here so none is silent:
      - **Task 1:**
        - the `credentials_bad_ids_refused` test's duplicate-id row should assert "twice";
        - `plugin_bad_forms_refused` lacks a non-ASCII case (`é@m`) and a bare `@`;
        - the check that an area id is not `HEAD` is case-sensitive, which matters on a
          case-insensitive file system (out of scope on Linux).
      - **Task 2:** the `config_with_plugins` test helper calls `find().unwrap()` on its fixture.
      - **Task 3:**
        - `write_atomic`'s cleanup removes a pre-existing temporary file on `EEXIST`; it should
          remove only a file it opened itself;
        - a failed `fsync` of the folder after the rename is reported as a failure without saying
          the file was written;
        - `read_regular`'s messages for an installed link, non-UTF-8 text and a file over 1 MiB
          give no way forward;
        - the diff takes memory in proportion to old lines times new lines: cap it, and show the
          whole files above a limit;
        - a change of the trailing newline alone shows no difference in the diff;
        - the name check is written three times and the installed-file read twice;
        - the `BadName` message has no full stop and no way forward.
      - **Task 4:**
        - no tests for hostile characters in the pair and check values, for end of input at the
          `[y/N]` of `init config ask`, or for duplicate and bad credential ids;
        - a type named `Default` shadows the prelude's; `Question.fixed` repeats `Kind::Fixed`;
          `check_build_user` is a thin wrapper;
        - two rules are still caught only at the end of the wizard: the integration branch
          against the base branch, and the `claude_args` rules;
        - `src/init/ask.rs` is 855 lines and could be split.
      - **Task 6:**
        - no tests for `ssh/` as a link or with a wrong mode, a wrong owner, or a file where a
          folder should be;
        - `set_permissions` after `mkdir` follows a link (a race that needs root's parent to be
          writable; the same in `install.rs`'s `make_folder`);
        - a credential that is a link is reported "present"; it could say "present (a link)"
          (`doctor` fails it anyway);
        - the `never_opens_a_credential` test's "bytes" probe could flake (about 1 in 10^8), and
          its name overstates what an output-only test shows.
      - **Task 7:**
        - no tests for a non-object `hooks`, a non-list `PreToolUse` or a non-object `env`;
        - `change_needs_terminal` asserts only `is_err`;
        - no two-build test of the per-build `Next:` lines, and the declined test asserts only
          `is_err`.
      - **Task 8 (container rows):**
        - I4 asserts an absence only, and part of its pattern holds strings the source never
          prints, so it should also assert a positive condition;
        - I3 checks the exit code and a hash, not the refusal's text;
        - I7 ends its script with `|| true`; `run.sh` has trailing whitespace (line 1267) and the
          container README has a long line.
      Closed in plan 4d. Done: Task 1's tests (Task 11); Task 3's `write_atomic` (Task 9), the failed `fsync` message, `read_regular`'s messages, the diff's cap, the trailing-newline change and `BadName` (Task 10), the name check and installed read once (Task 11); Task 4's tests and the two rules checked when asked (Task 11); Task 6's `set_permissions` on the opened folder (Task 9), "present (a link)" (Task 10), the `ssh/` tests and the `never_opens_a_credential` probe (Task 11); Task 7's tests (Task 11); Task 8's rows, `run.sh`'s trailing space and the README's long line (Task 11, Task 12). Dropped (plan 4d): the case of `HEAD` (Linux only), the test helper's `find().unwrap()`, the `Default` type name, `Question.fixed`, `check_build_user`, splitting `ask.rs`.
