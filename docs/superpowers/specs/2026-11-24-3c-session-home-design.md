# Plan 3c design: the session's home (closing the persistence gap)

**Status:** design, from the 3c design round with the owner (2026-11-24), checked once by a
builder's reading. Marks used throughout:

- **Decided:** made with the owner.
- **My call:** a proposal the owner can overrule.
- *To verify:* must be settled by the container test before the plan relies on it.

## Intent

Plan 3b's root step fingerprints a fixed list of the build user's files before every session. A
session runs as the build user, though, and can write anywhere in that home. It can leave behind
things that run or are read **after** the check:

- a `git` or `claude` early on `PATH`;
- shell startup files, which Claude Code's Bash tool applies;
- `~/.ssh/config`;
- gpg's settings;
- a hook in another repository.

Through any of these it can change the configuration after the check and put it back before the
next one ([10](../../10-open-questions.md), question 28;
[06](../../06-safety.md#the-persistence-gap-closed-except-cron-and-at)).

A longer list of files to check is the refusal-list pattern the git checks already abandoned. Plan
3c closes the gap **by construction**:

- nothing a session writes in the home survives it;
- what does persist is named in the root-owned config and checked;
- the build user's configuration is a root-owned template that changes only on the owner's word.

## Goals

1. **Nothing a session writes in the home outlives it**, except the folders the config names as
   persistent: the checkout, the worktrees, and the `binds` folders. Every git repository in them
   has its `.git` fingerprinted.
2. **The configuration sessions run with is root-owned and changes only on the owner's word.**
   Every change is recorded in the event log.
3. **No secret is ever in the template**, so it can be readable by all and its differences shown
   in full.
4. **The root step checks the same files the session starts from.**
5. **What a session runs comes from root-owned places.** That covers `claude`, `git`, `ssh` and
   `gh`, the toolchains and the pre-filled package caches. A session can use them but never
   change them.

## Non-goals

- **Denying cron and `at` to the build user.** This is plan 4 (`setup` step, `doctor` check). Until
  it lands, the docs say the gap is closed except for cron and `at`.
- **Limiting which packages or hosts a session can reach (network egress).** A session can always
  point a package manager elsewhere for its own run. Only network control (an allow-listing proxy,
  direct access blocked) can limit it. That is a separate layer, recorded as an **Open** question
  in docs/10 (Decided with the owner: not in 3c).
- **Creating the accounts, the first template, the credentials and the pre-filled caches.** That
  is plan 4's `init` and `setup`. 3c gives the layout and the commands. The container test sets
  them up by hand.
- **Updating `claude` (`accept claude-version`).** Later. 3c requires `claude` to be root-owned
  and outside the home.
- **Changing the build user's real home on the server.** It stays for interactive logins and
  setup.

## Anti-goals (a failure even if it works)

- A session influences a later session through anything except the persistent folders, whose git
  repositories are fingerprinted and whose content is the work.
- A secret is printed by `stage config`, `accept config`, the event log or a control line.
- The owner must accept changes they did not make (churn). That was 3b's `~/.claude.json` risk;
  3c removes it, not moves it.
- A tool a session needs fails because something it writes to is read-only.

## Constraints

- **The repository's rules** (CLAUDE.md): safety first; the root step never fails open; facts,
  not guesses; public-safe; one form per command; explicit over default; every new setting
  required.
- **The `+` prefix runs the root step with full privileges and without the unit's file-system
  namespacing** (*confirmed*, docs/07). It sees the real filesystem, never the session's private
  home. The design therefore makes everything the root step checks a real path that the session
  sees unchanged: the template and the persistent folders.
- **The command form** ([04](../../04-commands.md)): a verb with modes, the build after the mode.
  No aliases.
- **3b's built pieces stay where they still apply:**
  - the nonce and "already used";
  - the baseline's atomic write;
  - control lines;
  - the git allow list;
  - the `.git` fingerprint and the worktree rules;
  - the instruction-file check;
  - the wrapper's request, housekeeping and doctor;
  - the exit line;
  - the unit rendering and its value checks.

## Approaches

Three ways to give each session a home it cannot leave anything in were considered.

1. **A fresh empty home per session, filled from the template by the wrapper (chosen,
   Decided).**
   - **How:** the unit mounts an empty private home and binds the persistent folders into it. The
     wrapper copies the template in. Everything else is thrown away when the session ends.
   - **Pros:** tools work normally, since the home is an ordinary writable folder for the session.
     The root step checks exactly what the session starts from.
   - **Cons:** the mount ordering must be confirmed. The copy costs a moment per session.
2. **A fresh home with the template's files bind-mounted read-only, no copy.** Rejected: tools
   that save by renaming over a file fail (`~/.claude.json`, gpg, gh).
3. **Design A: the real home made root-owned, with writable islands.** Kept only as the fallback
   if option 1's mounts fail in the container. Claude Code's writable `~/.claude/` folders would
   persist, so the gap would partly return.

## What was decided

### The login: a long-lived token (Decided)

Claude Code uses a long-lived token from `claude setup-token`, never the normal, rotating login.
Nothing about the login lives in the home. The owner renews the token when it expires (validity
about a year, *to verify*). `doctor` (plan 4) warns ahead of expiry.

### Secrets in a root-owned credentials folder (my call)

`/etc/factoryctl/credentials/<build>/` is owned by root, `0700`, with files at `0600`. **File
names (my call):**

- `claude-token`;
- `gh-token`;
- `signing-key`: the commit signing key, ASCII-armoured;
- `ssh/<host-alias>`: one per deploy key. `<host-alias>` must match an `IdentityFile ~/.ssh/<host-alias>`
  line in the template's `.ssh/config`.

The unit renders one `LoadCredential=` line per file, listed when the unit is rendered. If systemd
loads a whole folder with one line, the plan may use that instead (*to verify*).

The wrapper places each secret for the session:

- the SSH keys into `~/.ssh/<host-alias>`, `0600`;
- the signing key imported into the session's gpg home (*to verify* unattended);
- `CLAUDE_CODE_OAUTH_TOKEN` and `GH_TOKEN` in `claude`'s environment.

**What the session can read (stated plainly):** gh runs as a child of `claude`'s Bash tool, and
children inherit `claude`'s environment. So **a session can read both tokens**, as well as the
keys placed in its home. That is no worse than today, where the login file and keys in the home
are readable by the session. The tokens belong to machine accounts with the narrow permissions
docs/06 already requires. Housekeeping's own git, before `claude` starts, gets only what it needs.

### The template and how it changes (Decided; location my call)

**Where it lives (my call):** `/etc/factoryctl/templates/<build>/`.

- Owned by root. Folders are `0755` and files `0644`, or `0755` where a file is executable.
- **Readable by all, writable only by root.** It holds no secrets, so the wrapper (the build
  user) can copy from it directly and the driver user can read it for `stage config` and `accept
  config`. No extra mount is needed.
- It holds a home folder's contents: `.claude/`, `.claude.json`, `.gitconfig`, `.config/git/`,
  `.ssh/config` and `known_hosts`, shell files if wanted, the package managers' configuration,
  and gh's and gpg's non-secret configuration.
- **It must hold nothing at the persistent folders' mount points** (for example nothing at
  `Projects/` when `~/Projects` is bound). The root step refuses a template that does (my call).
- **A file that looks like a secret is refused.** That means a private key header, or gh's
  `hosts.yml` with a token. The check runs in `accept config` and in the root step, names the file
  and never prints its content. The patterns are kept narrow and listed in the docs.

**The commands** (Decided; names Decided; no alias):

1. **`factoryctl stage config <build>`** (as the driver user) copies the template into
   `<state>/<build>/home-next/` (driver user, `0700`).
   - It refuses if a staging copy exists.
   - With no template yet, it creates an empty one and says so.
2. **The owner edits the staged copy.**
3. **`factoryctl accept config <build>`** shows, file by file, what differs between the staged
   copy and the template now, refuses a secret-looking file or a git config outside the allow
   list, and asks the owner to confirm.
   - The request becomes two lines: `nonce <hex>` and `staged <sha256 of the staged copy>`.
   - **Without a staged copy** it writes only the nonce line, as in 3b. This accepts the template
     as it now is, which serves the first baseline over a template set up by hand, and recovery
     after a direct edit (my call).
4. **At the next session start, the root step:**
   - checks the request;
   - if `staged`, checks the copy's hash and installs it into the template atomically (a new
     folder beside it, then a rename);
   - records the nonce and the new fingerprint in the baseline;
   - sends `factoryctl: accepted <nonce> <paths>`. **The paths are the differences against the
     baseline, computed by root**, so an admin's direct edit that rode along is still named to the
     owner.
5. **The driver logs the event and removes the staging copy** after a successful install (my
   call), as it removes the request.

### What persists: the config's `binds` (Decided)

- **A new required setting.** It holds a list of folders under the build user's home that persist
  and are bound into every session's home, for example `binds = ["~/Projects"]` (the owner's
  choice for M39: all of `~/Projects`). It is a list of folders, not a pattern, so what persists
  is always spelled out. There is no default.
- **What's always bound:** the checkout and the worktrees folder, inside or beside a `binds`
  folder, plus the `binds` folders themselves.
- **Every git repository found in a persistent folder has its `.git` fingerprinted** like the
  checkout's: config against the allow list, hooks, `commondir`, `gitdir`. The search is bounded
  (depth and count, my call: depth 3 below each folder, as many repositories as the 100,000-entry
  limit allows). An unreadable folder in it is refused.
- **Other content in persistent folders is the work.** It persists by design. Claude Code starts
  only in the checkout, and instruction files above it are checked (below).

### Toolchains and caches (Decided)

- **Toolchains are root-owned and read-only to sessions.** That covers .NET and its workloads, the
  Playwright browser, and anything else a build uses. They are installed outside the home, for
  example under `/opt`, and found through the template's configuration or environment settings
  (for example `PLAYWRIGHT_BROWSERS_PATH`).
- **A new required setting for paths a tool insists on finding in the home:** `read_only_binds`,
  a list of root-owned folders bound read-only into the home. Each is checked to be root-owned
  and not writable by others.
- **Package caches (Decided, option b).** There is a root-owned, read-only cache the owner fills
  as admin (for example `/var/cache/factoryctl/<build>/nuget/`), plus a fresh writable cache per
  session for anything missing.
  - The template's package-manager configuration points at both. For NuGet that is a fallback
    folder; the setting's name is *to verify*.
  - A session's downloads vanish with it.
  - A persistent writable cache is ruled out: it would let a session plant a package the next
    session's build runs.
- **User-installed tools vanish.** `pip --user`, `dotnet tool`, `npm -g` into the home and
  `cargo install` last only for their session. Anything meant to stay is installed by the owner
  as admin.

### The session's home (Decided: approach 1)

- The unit mounts an empty private home (`TemporaryFileSystem=` on the build user's home, owned by
  the build user, `0700`).
- It binds the persistent folders in writable (`BindPaths=`) and the `read_only_binds` read-only
  (`BindReadOnlyPaths=`).
- *To verify:* the owner and mode options, binds into the temporary folder, and their order.
- **The wrapper's order:**
  1. copy the template into the home, without following links and keeping modes;
  2. place the credentials;
  3. run housekeeping;
  4. run `claude`.
- **`PATH` is `/usr/local/bin:/usr/bin`.** The wrapper runs `git`, `ssh`, `gh` and `claude` by
  absolute path, each checked root-owned and not writable by others. `claude` is installed
  root-owned outside the home (where is *to verify*), with auto-update off (3b's B7).

### What the root step checks now

1. **The whole template, by fingerprint against the baseline (my call).**
   - The fingerprint's walk, limits and no-follow rules apply to the whole tree.
   - The git allow list applies by path to the template's `.gitconfig` and `.config/git/`.
   - The template's `.claude.json` is fingerprinted as it is: no list of skipped keys, since a
     session's changes to its copy vanish.
   - Nothing at the persistent folders' mount points, and no secret-looking file.
2. **The `.git` of every repository in the persistent folders**: the checkout, the worktrees and
   the `binds`, with 3b's rules. A new standard worktree is still not a change. A new repository
   in a `binds` folder is a change, like any other addition, and needs an accept (my call).
3. **Instruction files above the checkout, as the session sees them (my call):**
   - every level of the template from its top down to the checkout's path (for example the
     template's top and its `Projects/`, if the checkout is `~/Projects/X`). `.claude` at the
     template's top is the configuration, not an instruction file;
   - every real persistent folder on the way (a bound `~/Projects` is real);
   - the real folders above the home, and the worktrees folder, as in 3b.
4. **The rest as in 3b:** the API key and the accept request.

**Baselines from 3b (my call):** the baseline format becomes 2. A format-1 baseline is refused
with "the baseline was recorded before plan 3c: run `factoryctl stage config <build>` and
`factoryctl accept config <build>`", not with a list of every path as changed.

**What goes away:**

- fingerprinting the real home;
- the `~/.claude.json` key list;
- the home skip for `~/.claude`.

### `doctor` over the socket (my call)

A `doctor` request gets the same fresh home, template copy and credentials as a session. Its
checks change with it:

- `claude auth status` with the long-lived token;
- `gh auth status` through `GH_TOKEN`;
- signing with the imported key;
- `ssh -T` through the template's host aliases.

Their pass rules are *to verify* in the container. Plan 4's `doctor` also says sessions never see
the real home, and warns when the real home holds Claude Code or git configuration differing from
the template.

## The container test (part of the plan)

The test extends `tests/container/`, with the template, the credentials folder, a pre-filled cache,
a `binds` folder holding the checkout and a second repository, a root-owned stub `claude`, and the
new unit. Rows:

1. **Nothing survives outside the persistent folders.** A session writes `~/.bashrc`,
   `~/.local/bin/git`, `~/.ssh/config`, a gpg config, a change to its `~/.claude/settings.json`
   and a package into the writable cache. The next session sees none of them, and is `ready`.
2. **The work survives.** A commit in the worktree and a file in the second repository are both
   seen next session.
3. **A hook planted in the second repository's `.git`** is refused by the next root step, naming it.
4. **`stage config` → edit → `accept config` → the next session:** installed, `accepted`, the new
   setting present. A copy edited after confirming is refused.
5. **A direct root edit of the template** is refused, naming the file. `accept config` without a
   staged copy then accepts it, and `accepted` names it.
6. **A secret-looking file in the staged copy** is refused, naming the file only. **Something at a
   mount point in the template** is refused.
7. **Credentials:** the token and `GH_TOKEN` are in `claude`'s environment, the SSH key in
   `~/.ssh/<alias>` with mode `0600`, and none of them is in the template or the event log.
8. **A planted `git` or `claude` is never run.**
9. **The root step and the session see the same template and `.git` content**, compared by hash.
10. **The mounts:**
    - the home is a tmpfs owned by the build user with mode `0700`;
    - `binds` are writable;
    - `read_only_binds` and the pre-filled cache are read-only;
    - `/etc/factoryctl/credentials` is not readable by the session.
11. **A format-1 baseline** is refused with the upgrade message.
12. **3b's rows still pass**, adjusted for the template.
13. **A real `claude` with a long-lived token** runs one session end to end. The owner runs it;
    the token is never committed. It stays *to verify* until run.

If the mounts in rows 1, 2 and 10 fail, the round comes back to the owner with design A.

## Docs to change

- **docs/06:** layer 6 rewritten for the template and the persistent folders; the persistence gap
  answered (closed except cron and `at`).
- **docs/07:** the unit (`TemporaryFileSystem=`, `BindPaths=`, `BindReadOnlyPaths=`,
  `LoadCredential=`, `PATH`), the credentials folder, `claude` root-owned.
- **docs/04:** `stage config`, the new `accept config`, `session` and `doctor`.
- **docs/05:** `binds`, `read_only_binds`, and the template, credentials and cache paths.
- **docs/10:**
  - question 28 answered;
  - a new Open question on network egress;
  - the 3b `~/.claude.json` "to verify" row closed as no longer needed;
  - new "to verify" rows from this design.
- **CLAUDE.md:** the plans table.

## Left to the builder

- the copy routine (it may reuse the fingerprint's no-follow walker);
- the staged copy's hash (it may reuse the fingerprint's form);
- the install's ordering, so a crash never leaves a half-installed template or a baseline ahead
  of it;
- the exact secret-looking patterns;
- the repository search's bounds within the limits above;
- test seams in the style of 3b (`RootEnv`, `WrapperEnv`).

## Amended during the build (2026-11-24)

The build changed the design where the code or the real system disagreed with it. Each change is a
ruling in the build's ledger (`.superpowers/sdd/2026-11-24-3c-session-home/progress.md`, quoted by
its heading); the docs describe what was built ([06](../../06-safety.md#the-sessions-home-plan-3c)).

- **Binds and read-only targets are folders directly in the home,** not starting with `.` (not
  "folders under the build user's home", and no `~/.cache/…` targets). systemd makes the folders
  on the way to a mount point `root:root 0755`, where the session could write nothing. Ruling F1
  (Task 10), replacing the Task 3 carry into Task 4 (no bind covering a dot path, `~/.cache/`
  allowed).
- **Caches and toolchains are pointed at root-owned folders outside the home** through the
  template's settings (`PLAYWRIGHT_BROWSERS_PATH`, NuGet's fallback folder, its name *to verify*),
  not bound under `~/.cache`. Ruling F1 (Task 10).
- **`accept config` skips a persistent folder the driver user cannot read,** naming it ("checked by
  the root step at install"); the template's levels are still checked. Ruling F2 (Task 10).
- **`doctor` checks gh with `gh api user`,** not `gh auth status` (which exits 0 with an invalid
  token in gh 2.46.0). Ruling F3 (Task 10).
- **No `--yes` on `accept config`:** with a staged copy a terminal is required and `[y/N]` asked; a
  declined prompt exits 1, writing nothing. docs/04 lists `--yes` as deliberately not provided.
  Ruling "reverses A1's --yes" (Task 7) and the Task 7 fix round.
- **The root step sees the session's mounts.** The constraint above ("the `+` prefix runs the root
  step … without the unit's file-system namespacing, *confirmed*") is wrong for systemd 259:
  `TemporaryFileSystem=`, `BindPaths=` and `BindReadOnlyPaths=` apply to `+` commands;
  `PrivateTmp=`, `ProtectSystem=` and `ProtectHome=` do not. The design still holds: the template is
  outside the home and the bound folders are the host's own. Ruling "T1 row 6" (Task 1).
- **The repository search is full-depth,** not "depth 3": each bind searched to the bottom, the
  checkout and worktrees included, with its own 1,000,000-entry limit and a depth cap of 256.
  Rulings "replaces depth 3 and the shared-limit ruling" and "T4 concern 1" (Task 4).
- **A bare repository, or any folder git could take for a git dir, is refused by names:** `HEAD`
  beside `objects`, `refs` or `commondir`, whatever their kinds, inside `.git` folders too (except
  their top, `worktrees/<n>` and, for `HEAD` with `refs`, `logs/`). Rulings "T4 fix round 2" and
  "T4 round 2 concern 1" (Task 4).
- **A worktree admin folder must hold a regular-file `commondir`,** else refused (an empty or
  leftover one included). Ruling "T4 fix round 3" (Task 4).
- **A staged accept takes the template's change alone** (stricter than this design's ride-along):
  any change outside the template, a standard new worktree aside, refuses the session naming it,
  until a nonce-only accept takes it. Ruling "final" I2 (final review).
- **No template link reaches a persistent folder:** a link whose text is ever at or below a bind or
  read-only target, or ends above one, is refused; and no link's target goes through another link
  of the template. Ruling "final" I1 (final review), with the security review's addition.
- **The build's own tokens look like secrets:** `sk-ant-`, `ghp_`, `gho_`, `ghs_`, `ghu_` and
  `github_pat_`, at a word's start with at least 20 token characters. Ruling "final" I3 (final
  review).
