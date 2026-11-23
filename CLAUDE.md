# CLAUDE.md

Guidance for agents working in this repository.

## What this is

`factoryctl` is a planned command-line tool, in Rust, that runs **unattended agent builds** on a GitHub
repository: a list of areas done in order, each by Claude Code sessions on its own branch, merged into
an integration branch by a **gate** only when it is safe, stopping for the owner when the work needs
them. It replaces bash tooling that ran the first such build (Milestone 39 of Consultologist-Blazor).

**Status (2026-11-21): design only, no code.** The design is in `docs/`. The owner's design review
(`TODO/2026-11-21-design-review.md`) is done and its decisions are written into `docs/`. Every point
is marked **Decided** (agreed with the owner), **Proposed** (a recommendation) or **Open**. Nothing
should be built before the owner approves the design; the next steps are:
1. ~~the owner reviews `docs/`~~ (done 2026-11-21);
2. ~~check the "to verify" points against the official docs~~ (done 2026-11-21; questions 21 and 22
   decided from it); run the *to test* checks the docs left open (`docs/10-open-questions.md`, "Still
   to test"), and settle the remaining open questions;
3. a written plan (the `superpowers:writing-plans` skill), approved by the owner;
4. build, test, release.

## Where things are

| Path | Holds |
|---|---|
| `docs/` | the design: intent, approaches, the build model, commands, configuration, safety, the build server, distribution, moving M39 over, open questions. **The source of truth for what to build** |
| `TODO/` | the build's weak spots found while running M39, and which belong to `factoryctl`; what each plan leaves for the next |
| `TODO/v2/` | ideas for a second version (role users, a review stage, other shapes of work). **Not for v1:** v1 is the M39 shape |
| `reference/m39/` | **frozen copies** of the M39 tooling being replaced (the driver, the guard and its settings, the runbook, the E2E script, the build config), with their provenance. Read-only |
| `reference/vps-setup/` | **frozen copies** of the general server scripts, the generalised form of the M39-specific tooling and the first attempt to supersede it: the build helpers, the server check (the starting point for `doctor`), the repository cloning, the Playwright copy. Read-only |
| `reference/*.md` | facts gathered while building and running M39, and checked against the official docs: Claude Code, GitHub, systemd, the run's lessons |
| `README.md` | the owner's one-line description |

Read in this order for context: `docs/README.md` → `docs/01-intent.md` → `docs/03-build-model.md` →
`docs/06-safety.md` → `reference/m39/run-areas.sh` and `guard-protected-paths.sh` →
`reference/vps-setup/build-helpers.bash` and `check-server.sh` →
`reference/m39-run-lessons.md` → the rest as needed.

## Decided, in one place

- **Name:** `factoryctl` for the repository, the command, the `.deb` package and the crate
  (`publish = false`; crates.io's `factory` is taken). Not to be confused with `factory`, the build
  user and host name on the example server, nor with `~/.config/factory-builds/`, the bash helpers' folder.
- **Language:** Rust. Rust 1.99 with clippy and rustfmt is on the owner's laptop.
- **Every build has the M39 shape** ([03](docs/03-build-model.md)); what changes between builds is
  configuration, never behaviour.
- **Subcommands, in the sentence form** (a command with more than one mode names it, no default
  mode; the build after the mode; value options as long flags only): `run background|foreground`,
  `log show|follow`, `watch text|raw`, `stop session|area|clear|status`, `accept config`, `grant
  sessions`, `list`, `init ask|file` (a guided wizard), `doctor` (checks), `setup` (**prints**
  instructions, never acts), and `session` and `guard` (run by systemd and Claude Code, not people);
  proposed: `status`, `rulings`, `events`, `version`, later `stop abort` and `accept claude-version`
  ([04](docs/04-commands.md)).
- **Config:** proposed TOML, **root-owned** in `/etc/factoryctl/builds/<build>.toml`, so a session cannot
  weaken its own protection ([05](docs/05-configuration.md), [06](docs/06-safety.md)).
- **Distribution:** a `.deb` built by GitHub Actions, published to an apt repository (proposed: GitHub
  Pages at `apt.consultologist.ai`), installed root-owned ([08](docs/08-distribution.md)).
- **This repository is private until it is ready,** then public (Pages and branch rulesets need a
  public repository on GitHub's Free plan).
- **M39 finishes on the bash tooling;** `factoryctl` starts with the next build ([09](docs/09-m39-handover.md)).
- **Two users (three accounts with the admin):** the driver runs as a new driver user holding the
  only token that can merge, the stop file and the state; the sessions run as the build user
  (`factory` on the example server) and cannot reach them. The driver starts sessions through a
  socket-activated systemd service (no sudo rule) and makes every safety check itself
  ([06](docs/06-safety.md), [07](docs/07-build-server.md)).
- **The guard's hook is in Claude Code's managed settings**, matches every tool, refuses unknown
  tools, and exits 2 on every failure, including a panic ([06](docs/06-safety.md)).
- **Defaults only where they follow from the build name;** every other setting is required
  ([05](docs/05-configuration.md)).
- The rest of the 2026-11-21 review's decisions: [10](docs/10-open-questions.md#decided-in-the-2026-11-21-design-review).

## Rules

### Safety comes first

The gate and the guard are the point of this tool. A change must never let a session merge, touch the
base branch, tag, release, force-push, edit protected paths, edit factoryctl's config, or switch the
guard off ([06](docs/06-safety.md)). The guard **never fails open**. Every gate and guard rule gets a
table test; the M39 security reviews' findings (renames, `--setting-sources`, nested instruction files,
ignored files, direct pushes) are regression tests, not history.

### Parity with M39 unless a change is deliberate

`docs/09-m39-handover.md` lists every M39 behaviour to keep. When `factoryctl` differs on purpose,
the design says so. `reference/m39/` is the evidence; never edit it.

### Facts, not guesses

Claude Code and GitHub change. Check a detail against the official docs, or by running it, before
relying on it, and say what version it was checked against (`reference/claude-code-notes.md`). Never
write a guess as a fact; mark it "to verify".

### Public-safe

The repository will be public. No secrets ever (passwords, tokens, keys, TOTP secrets), and no private
details of the owner's servers (IP addresses, real SSH ports, key ids, email addresses). Use
placeholders (`<admin>`, `<builder>`, `<driver>`, `<host>`) as the design does; the real values live in the private
`vps-setup` repository's `example.toml`.

### How the owner works

- **Plan before building,** and get the owner's approval of the plan.
- **Small commits grouped by concern,** several per pull request.
- **Signed with the owner's key** (`git commit --gpg-sign=<owner key id>`; the id is in `vps-setup`'s
  `example.toml`, `gpg.owner.key_id`). If the key is locked, ask the owner to unlock it; never commit
  unsigned. **No AI attribution** in commits, pull requests or files (on this laptop; the build server's
  own key allows it, this repository does not use that key).
- **Merge, tag, release, publish only on the owner's word.** Commit and push only when asked.
- **Pull request and issue edits through REST** (`gh api -X PATCH …`): `gh pr edit` fails on some of
  the organisation's repositories.
- **Tell the owner early** about anything deferred or held; never leave a state silent. **Explicit over
  default:** a new setting starts empty and is refused until chosen, rather than defaulting to a
  plausible value.
- For lookup or search subagents, a faster model is fine; keep deep reasoning on the main model.

### Rust conventions (proposed, confirm with the owner when code starts)

`cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test` in CI; `clap` for subcommands;
`serde` + `toml` for config with unknown keys refused; shell out to `gh api` (REST) for GitHub
([02](docs/02-approaches.md)); no `unwrap` on input that comes from outside the process.

## Related repositories

| Repository | What it is | Touch it? |
|---|---|---|
| `Consultologist/Consultologist-Blazor` | the app being built by M39; holds the live bash tooling (`scripts/m39-build/`, the runbook) | **No.** Those are protected paths of a running build; changes there are the owner's |
| `Consultologist/vps-setup` (private) | how the build server is set up: accounts, SSH, herdr, GitHub access, toolchain, the bash helpers, `example.toml` with the real values | read it for server facts; it has its own agent and `CLAUDE.md` |
| `Consultologist/factoryctl` (this) | the tool | yes |
