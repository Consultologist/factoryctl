# Carried from plan 3c (2026-11-24)

What plan 3c (the session's home: a fresh home per session from a root-owned template, `stage
config` and `accept config`, the persistent `binds`, credentials through `LoadCredential=`, tools by
root-owned absolute paths) leaves for later plans. Each item says where it lands. When the
`factoryctl` repository is on GitHub, each item becomes an issue there and this file is deleted.
Plan 3b's note ([2026-11-24-plan-3b-carried.md](2026-11-24-plan-3b-carried.md)), plan 3a's
([2026-11-23-plan-3a-carried.md](2026-11-23-plan-3a-carried.md)) and plan 2's
([2026-11-23-plan-2-carried.md](2026-11-23-plan-2-carried.md)) still hold the items they gave plan 4.

## For the plan that writes `init`, `doctor` and `setup` (plan 4: 4a, 4b, 4c)

Plan 4 is three plans (the owner, 2026-11-24): 4a `doctor` and `info`, 4b `init`, 4c `setup`.
What 4a leaves is in [2026-11-24-plan-4a-carried.md](2026-11-24-plan-4a-carried.md).

- [x] **Deny cron and `at` to the build user: the `doctor` check** (plan 4a: the root half's
      `cron and at`).
- [x] (4c) **Deny cron and `at` to the build user: the `setup` step.** Done (plan 4c: step 4, No
      cron or at for the build user). Until then the persistence gap was closed except for them
      ([06](../docs/06-safety.md#the-persistence-gap-closed-except-cron-and-at)).
- [x] (4b and 4c done) **`init` and `setup` create what the container test made by hand**
      (**Decided**, the owner, 2026-11-26: `init` writes the units, the credentials folders and the
      managed settings; everything marked 4c below is `setup`'s, printed for the admin to run)
      ([07](../docs/07-build-server.md#the-sessions-home-and-its-credentials)):
      - (4c) the template `/etc/factoryctl/templates/<build>/` (root; folders `0755`, files
        `0644`), from the build user's current configuration, with no secret in it, then the first
        `accept config`; done (plan 4c: step 13, The template, and its first baseline);
      - (4b done: `init credentials` makes the folders, parent `0700`, and `init units` renders the
        unit from `[home] credentials`; 4c done: the tokens and keys, step 8, The credentials: tokens and keys) the credentials folder
        `/etc/factoryctl/credentials/<build>/` (root `0700`, files `0600`):
        `claude-token` (`claude setup-token`), `gh-token`, `signing-key`, `ssh/<host-alias>`;
        and the unit rendered with one credential id per file (`render_service`'s `credentials`);
      - (4c) the pre-filled package caches and toolchains, root-owned outside the home (for example
        `/opt/ms-playwright`, `/var/cache/factoryctl/<build>/nuget/`), and the template's settings
        that point at them (`PLAYWRIGHT_BROWSERS_PATH`; NuGet's fallback folder, its name *to
        verify*); done (plan 4c: step 12, Caches and toolchains, root-owned);
      - (4c) a root-owned `claude` at `/usr/local/bin/claude`, the native single binary,
        auto-update off (where the native installer puts it, and how to install it so, *to verify*); done (plan 4c: step 6, Claude Code, root-owned; how to install it as root stays *to verify*, carried in the 4c note);
      - (4c) `safe.bareRepository=explicit` in `/etc/gitconfig`, the second line of defence
        behind the root step's git-dir rule; done (plan 4c: step 5, Git ignores bare repositories).
- [x] **`doctor`** (plan 4a):
      - warns when the build user's real home holds Claude Code or git configuration that differs
        from the template (an interactive login sees it; no session does): the root half's
        `real home`, compared by content (ruling R3);
      - warns ahead of the Claude Code token's expiry (its validity, about a year, *to verify*):
        `claude token age`, a warning past 330 days (ruling R8);
      - the "session's home" row of [04](../docs/04-commands.md#factoryctl-doctor-build): the
        template (`template`) and a baseline exist (through the doctor connection, ruling R2), the
        credentials folder's modes (`credentials folder`; the files in the root half's `credential
        files`), the tools root-owned with their folders (`tools`), `PATH` exactly
        `/usr/local/bin:/usr/bin` (`units`, compared with the rendered units).
- [ ] **`doctor`'s login checks' pass rules with real tokens** (`claude auth status` with a
      long-lived token; `gh api user` with a valid machine-account token), *to verify*
      ([10](../docs/10-open-questions.md#still-to-test)): the build server, or the container with
      `FACTORYCTL_REAL_TOKEN`.
      Kept: see the 4d note (TODO/2026-11-27-plan-4d-carried.md).
- [x] **`doctor` and a pending accept request** (plan 4a: decision 4, `doctor` does not connect
      while one is pending; ruling R1, `run`'s check 5 skips its doctor request too; seen in the
      container) (the final review of plan 3c, I5): a `doctor`
      connection runs the root step, which spends an accept request the owner gave, with neither
      the driver's log of it (`config_accepted`) nor its cleanup (the request and the staged copy
      removed). `doctor` must refuse while a request exists, or spend it exactly as the driver does.
- [ ] **A real `claude` with a long-lived token,** one session end to end under the session's home
      (the container test's row 13): the owner's to run, `FACTORYCTL_REAL_TOKEN=<path>
      tests/container/run.sh`.
      Kept: see the 4d note (TODO/2026-11-27-plan-4d-carried.md).
- [ ] **The 3b items still open** in [the 3b note](2026-11-24-plan-3b-carried.md): installing the
      units (4b, done), the first baseline's `setup` step (4c, done: plan 4c step 13), the sandbox with a real build,
      the checks still to run on the server. `doctor`'s baseline and session-service checks are done
      (plan 4a).
      Kept: see the 4d note (TODO/2026-11-27-plan-4d-carried.md).

## Later

- [x] **The credentials folder at `0710 root:factoryctl-drivers`** (an option, not decided; the
      owner, 2026-11-24, while planning 4a). Today `/etc/factoryctl/credentials/<build>/` (and its
      `ssh/`) is root `0700`, so only `sudo factoryctl doctor` (its root half) can check the
      files' modes. With `0710` and the group, the driver user could `stat` each file by the name
      the config implies (`claude-token`, `gh-token`, `signing-key`, `ssh/<alias>`), without
      listing the folder or reading a file, so the driver user's own `doctor` would check them
      too. Cost: the driver user learns each file's existence, size and times (when a token was
      replaced), nothing of its content; the build user is not in the group (`doctor` checks it).
      Changes docs/05 and docs/07's decided `0700`; `init` (plan 4b) would set it. Still an option
      after plan 4a, whose decision 3 keeps `0700`; carried in
      [the 4a note](2026-11-24-plan-4a-carried.md).
      Done (plan 4d: Task 3). The build's folders are `0710 root:factoryctl-drivers`; `run` and `doctor` check the files by name.
- [x] **Network egress** ([10](../docs/10-open-questions.md), question 29, **Open**): an
      allow-listing proxy or a local package feed; not in 3c (the owner, 2026-11-24).
      Dropped (plan 4d): decided not v1 (question 29): the risk is in docs/06, the proxy idea in `TODO/v2/network-limits.md`.
- [x] **The guard does not refuse `factoryctl stage`** (done in the final wave, 2026-11-24: the rule
      now lists `stage`, with a table row) (its rule lists `run`, `stop`, `accept`,
      `grant` and `session`). Harmless as it stands: as the build user `stage config` refuses
      (driver user only) and cannot write the driver's state; but "driving the build" in
      [06](../docs/06-safety.md#4-the-guard-factoryctl-guard-a-claude-code-hook) should name it.
      Found while writing the docs (Task 11).
- [x] **The deferred minors of the plan 3c ledger**
      (`.superpowers/sdd/2026-11-24-3c-session-home/progress.md`), carried until the final review;
      those it fixes are ticked then:
      - (Task 1) the merged notes say "the owner's laptop" (`reference/systemd-notes.md`, append-only;
        not a private detail);
      - (Task 3) `without_userinfo` stops at the first `/`: an unencoded `/` in a password stays
        shown (git would not use such a URL either);
      - (Task 4) `in_refs` matches a `refs` component anywhere in the path (the hint's wording only);
      - (Task 8) the "(through its link…)" suffix is missing for a link chain back to its start
        (the message only);
      - (Task 9) a missing blank line in `tests/units.rs`; ~~an unreachable alias error branch in
        `place_credentials`~~ (gone in the final wave: the shared id check runs first).
      Closed in plan 4d. Done: `without_userinfo` hides everything up to the last `@` before the host (Task 9; scp-like forms in Task 11). Dropped (plan 4d): "the owner's laptop" in `reference/systemd-notes.md` (append-only, not private), `in_refs`' hint wording, the link-chain suffix (message only), the blank line in `tests/units.rs`.
- [x] **Given to the final review's fix wave** (all done in the final wave, 2026-11-24, with the
      final review's own findings: a template link into or above a persistent folder or through
      another link, a staged accept with changes outside the template, the build's tokens as
      secrets, the template's path root's up to `/`, the staged copy removed only while it is the
      one accepted, staged entries the driver user's with no hard links, reserved ssh aliases):
      - (Task 6) `install_template` is `pub` and installs with no check (tests only): restrict it;
      - (Task 6) errors on the `.new` copy name its temporary paths: name `~/…` instead;
      - (Task 7) two test doc comments over 100 columns;
      - (Task 9) the unit accepts any valid credential id (a bare `ssh`, unknown kinds) that the
        wrapper later refuses: one rule, the known kinds only;
      - (ruling after Task 8) a tool must be an executable binary, not a script: the tool check is
        to refuse a file starting `#!` (its interpreter is not checked): built.

## From the final fix wave's re-review (2026-11-24), parked for plan 4

- [x] **A bind that does not strip against the home is dropped silently** from the root step's mount points (`src/service/root_step.rs`, `mount_points`, `filter_map`), which turns the link rule off for it. It cannot happen today (the config resolves binds against the same home), but it should fail closed as `fill_home` does.
      Done (plan 4d: Task 9).
- [x] **The refusal "accept them first with `factoryctl accept config <build>` (no staged copy)"** does not say how to set the staged copy aside: `accept config` reviews `home-next` whenever it exists. The same holds after the rare "installed, baseline not recorded" refusal. Both fail closed; the owner needs a documented way (or a `stage config` mode) to set `home-next` aside.
      Done (plan 4d: Task 9). The refusals name how to set the staged copy aside.
- [x] **ssh's default identity names as aliases** (`id_rsa`, `id_ecdsa`, `id_ecdsa_sk`, `id_ed25519`, `id_ed25519_sk`, `id_dsa`) are accepted as `ssh-<alias>`. A key placed there is offered to every host, not only its alias's. Refuse them with the other reserved names.
      Done (plan 4d: Task 9).
- [x] Two comment lines over 100 columns (`src/commands/accept.rs` ~148, `src/service/above.rs` ~37).
      Done (plan 4d: Task 11).
