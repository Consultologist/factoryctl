# Carried from plan 4c (2026-11-26)

What plan 4c (`setup`, and `[home] deploy_keys`) leaves for later plans. Plan 4 was three plans
(the owner, 2026-11-24): 4a `doctor` and `info`, 4b `init`, 4c `setup`. The next is plan 5, the
`.deb` and the apt repository. When the `factoryctl` repository is on GitHub, each item becomes an
issue there and this file is deleted. The earlier notes
([4b](2026-11-25-plan-4b-carried.md), [4a](2026-11-24-plan-4a-carried.md),
[3c](2026-11-24-plan-3c-carried.md), [3b](2026-11-24-plan-3b-carried.md),
[3a](2026-11-23-plan-3a-carried.md), [2](2026-11-23-plan-2-carried.md),
[1](2026-11-23-plan-1-carried.md)) have their 4c items ticked.

## The runbook skeleton, printed by `setup`

- [x] **A skeleton of the runbook, written with the build's names filled in** (decision 7: later;
      [10](../docs/10-open-questions.md), question 4, stays **Open**). `setup` step 16 prints the
      names only. Proposed (question 4): the names and the steps the gate needs, for the owner to
      complete with the build's areas and rules, including the rule that only the owner's comments
      are followed ([06](../docs/06-safety.md#9-comments-from-strangers)). The M39 runbook is the
      model.
      Done (plan 4d: Task 8). `factoryctl runbook <build>` prints it, and `setup`'s step 15 names it.

## The *to verify* items `setup` prints but cannot settle

- [ ] **Installing `claude` as root** (step 6): where the native installer puts the binary, and how
      to install it so it lands at `/usr/local/bin/claude`, root-owned, with auto-update off.
      `setup` says it is *to verify*.
      Kept: see the 4d note (TODO/2026-11-27-plan-4d-carried.md).
- [ ] **Whether `claude -p` needs the trust in `.claude.json`** (step 13): `setup` tells the
      admin to put the checkout there, and says whether `-p` needs it is *to verify*.
      Kept: see the 4d note (TODO/2026-11-27-plan-4d-carried.md).
- [ ] **The 4c steps on a real server and a real repository:** the container test runs the commands
      it can and names the rest as not run (GitHub, real tokens, a shell as another user,
      `tests/container/README.md`; the run of 2026-11-26 passed 190 of 190 rows); the owner's first real run of the printed
      steps is the check.
      Kept: see the 4d note (TODO/2026-11-27-plan-4d-carried.md).

## The 4b note's "Later" items

Standing when plan 4c ended; plan 4d ticked them below ([the 4b note](2026-11-25-plan-4b-carried.md#later)):

- [x] `/etc/claude-code/managed-settings.d/` drop-ins are checked by nothing.
      Done (plan 4d: Task 4).
- [ ] Whether Claude Code rejects a whole managed-settings file over one malformed hook entry
      (*to verify*).
      Kept: see the 4d note (TODO/2026-11-27-plan-4d-carried.md).
- [x] `init settings` rewrites the file with sorted keys.
      Done (plan 4d: Task 9).
- [x] The deferred minors of the plan 4b ledger.
      See the 4b note: closed in plan 4d.

## The deferred minors of the plan 4c ledger

(the lines marked "minor (deferred)" in the build's ledger; the final review fixed some, which are
ticked.)

- [x] **Task 1:**
  - `check_deploy_key_set` in `src/init/ask.rs` repeats the "has no key for" text of
    `check_deploy_keys`;
  - `ask_one`'s Pairs and PairsWhole split uses `unreachable!`;
  - the `alias_of` closure in `deploy_keys_rules` is redundant;
  - only one unmatched-credential case is tested;
  - the wizard cannot remove a pair once it is given.
      Closed in plan 4d. Done: `check_deploy_key_set`, `unreachable!`, the `alias_of` closure and the unmatched-credential case (Task 11). Dropped (plan 4d): the wizard cannot remove a pair (re-run it, or `init config file`).
- [x] **Task 2:**
  - a failed write to standard output exits 1 silently (`src/setup/mod.rs`);
  - the output makes a `from_utf8_lossy` round trip.
      Closed in plan 4d. Done: the failed write to standard output (Task 10). Dropped (plan 4d): the `from_utf8_lossy` round trip.
- [x] **Task 3:**
  - `ssh_files_filled_in` pins only `AllowUsers`, `Match` and the keys path, not the 04 and 05
    lines or the `printf | tee` form;
  - no test of the caches step's place in `mod::steps` (Task 4 has it);
  - `usermod` on a missing build user fails (the prose frames it).
      Closed in plan 4d. Done: `ssh_files_filled_in` (Task 11). Dropped (plan 4d): the caches step's place (Task 4 has a test), `usermod` on a missing user (the prose frames it).
- [x] **Task 4:**
  - step 8's order: claude-token's paste line comes before its how-to, and the token how-to
    comes after gh-token's install;
  - no "As the admin" line ends the owner's heading before signing-key;
  - [x] `GNUPGHOME` is left exported and its `gpg-agent` running (fixed: `gpgconf --kill gpg-agent`, `unset`);
  - [x] empty plugins print "installed: ." (fixed; deploy keys are never empty);
  - `acl_for_each_checkout` does not assert five lines;
  - the task's report has a test-count slip.
      Closed in plan 4d. Done: step 8's order and the "As the admin" line (Task 10); `acl_for_each_checkout` (Task 11). Dropped (plan 4d): the task report's count slip.
- [x] **Task 5:**
  - the S9 test matches any quoted literal in `doctor`'s sources, so generic words could survive
    a rename;
  - `whose_shell_is_named`'s `As ` match and whitelisted prefixes would miss a missing "As the
    owner" before `gh api`;
  - [x] `gh auth logout` without `--hostname` may prompt when several hosts are logged in (fixed:
    `--hostname github.com --user <owner-login>`).
      Closed in plan 4d. Done: the S9 test and the shell-naming test (Task 11).
- [x] **Task 6:**
  - the stdin-fed `bash -e` (folded into a fix as the way the lines run);
  - `/etc/cron.deny` is left as an empty file after cleanup (D8 had removed it);
  - `userdel` errors are hidden, and groups `b4c`, `d4c` and `factoryctl-drivers` membership are
    not in the leftover check;
  - `check "S4…" true` cannot fail, and its names are hard-coded;
  - `| head -n 1` under `pipefail` (theoretical);
  - `bash -e` does not stop inside `&&` lists or `if` conditions (pre-existing, acceptable).
      Closed in plan 4d. Done: `/etc/cron.deny` restored as found, `userdel` errors shown and the groups in the leftover check, "S4" made able to fail (Task 11). Dropped (plan 4d): the stdin-fed `bash -e`, `head -n 1` under `pipefail`, `bash -e` inside `&&` (the container's own runner, acceptable as is).
- [x] **Task 7 and the final review:**
  - docs/04's ruling labels S1 to S12 read like the container's rows S1 to S5, which are another
    set;
  - some prose quotes a value (`Fill the staged copy at …`, `As …`), where S3 says prose names
    values unquoted;
  - step 14 opens with two `As …` lines in a row (the admin's shell, then the owner's gh login
    in it): correct, but awkward to read;
  - pasted without `-e`, the `test -s` after `gh api meta` fails silently; the clone's
    `StrictHostKeyChecking=yes` then stops it ("Host key verification failed"), but nothing says
    why at the line itself: add an `|| echo …` explaining that `gh api meta` failed;
  - `a_driver_block_is_followed_by_the_admin_line` compares adjacent steps only, and unwraps
    the next step's first command;
  - docs/04's placeholder list omits `<file>` (step 7's prose).
      Closed in plan 4d. Done: the ruling labels, the quoted values in prose, step 14's two `As …` lines, the `|| echo …` after `gh api meta`, and the placeholder list's `<file>` (Task 10); the driver-block test (Task 11).
