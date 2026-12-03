# Several builds at once: the later release's note

**Purpose of the later release:** let one server hold several builds' configs and run them at the
same time. 0.2.0 allows one build's config per server (the owner, 2026-12-01, decision 2; the
0.2.0 plan's Task 8). Its review (E, 2026-12-01) found what breaks with two builds: the guard
checking every build's home, two runs reading each other's tokens through `/proc`, and a refused
`run`'s advice.

## Tests moved out of 0.2.0's Task 7 (review R2-5)

Task 7's tests use one config each. These two need several installed configs and belong to this
release:

- **`writes_only_its_build`:** with two builds installed, `init settings <build>` writes only
  `/etc/factoryctl/claude-code/<build>/managed-settings.json`, from that build's own
  `[guard] plugins`. The other build's folder and file stay as they were.
- **`other_builds_config_is_not_read`:** `init settings <build>`, the root step, the wrapper and
  `run`'s `session settings` check read only that build's config. Another build's config that is
  invalid, unreadable or a link changes nothing for this build.

## What 0.2.0 does instead (Task 8)

One build's config per server (decision 2). `config::config_files` lists `/etc/factoryctl/builds`
once for every loader (each `*.toml`; a `.bak` or a `README` is not a config; a hidden `*.toml` is
refused), and `config::load_only` / `only_this_build` refuse a second. On it:

- `run` stops before any check that could reach a session (exit 3, naming the files and the one to
  keep); the driver checks again at the start of the loop and before each session is counted
  (`stopped_for_owner`, `several_builds`);
- the root step refuses the session (`factoryctl: refused several build configs …`), before it acts
  on an accept request;
- the guard reads `FACTORYCTL_BUILD` (the unit sets it) and refuses every call unless the one
  config installed is that build's (decision 20; Claude Code passes the session's environment to
  the hook: the hooks docs and a run of 2.1.330, 2026-12-02);
- `doctor` fails `one build`; `init config|accounts|units|credentials|settings` refuse beside
  another build's config (R4-4);
- across configs, `init accounts` refuses an account that is a driver in one and a build user in
  another, and a shared build user (E3, `config::check_roles_across`); `run` and the root step
  refuse the build user in `factoryctl-drivers` or sharing a group with the driver user (R2-8).

The later release removes the one-build refusals, keeps the guard's own-build rule and the account
rules, and answers each finding below before it does.

## The review's findings (E, 2026-12-01)

- **E1:** the guard classified every path against **every** build's home; another build user's
  `0750` home cannot be searched, so each check was `Unchecked` and every Write and Edit was refused
  in both builds (seen, in a real unit too). Closed, but nothing could be built. (0.2.0's guard
  applies its own build's config only, which answers this one if kept.)
- **E2:** two builds with one build user can run together (the lock is per build); a session read
  the other's placeholder token through `/proc` (seen). A refused `run` still started a `doctor`
  unit, and its `pkill -u` advice would kill the good session.
- **E3:** one build's driver user can be another's build user; such a session got the
  `factoryctl-drivers` group (seen), and so the sockets. (Refused in 0.2.0.)
- **E4:** two builds can claim the same GitHub work, and one could merge the other's (by reading the
  code; not run).
- **E5:** even a valid new config changed running builds (the guard loaded them all).
- **E6:** a fine-grained token covers one owner only.
- **E7:** restarting `user@` stops every build of a shared driver user.
- **The guard's build name (0.2.0's final review, M3):** the guard applies the config named by
  `FACTORYCTL_BUILD`, which the session unit sets. A session that writes `env.FACTORYCTL_BUILD` into
  its home's `~/.claude/settings.json` (if Claude Code reloads it, or for a nested `claude`) changes
  the build the guard applies. Harmless with one config per server (any other name refuses
  everything); with several builds it would let a session be guarded by another build's rules. Before
  several builds return: pin the variable in the build's managed settings `env` (managed outranks the
  user's; *to verify*), or derive the build from the mounted settings file instead.

## Test rows from the earlier Task 8 plan (several builds, decided 2026-11-30, then moved here)

- two builds' sessions at once, each kept apart from the other's files, tokens and processes;
- the stray-process rule with two builds (a process of one build's user must not stop the other,
  nor be missed);
- one build ending while the other goes on;
- two drivers under one driver user (the lock, the state folders, `user@` restarts: E7);
- a broken config stopping both builds (today one bad `*.toml` stops every loader);
- the shared driver token (E6: a fine-grained token covers one owner).

The container rows that add a second build (`m40`'s I rows, `m41`'s A and S1 to S5 rows) move `m39.toml` aside
while they run and put it back; row `O1` tests the refusal. With several builds back, they can keep
both configs installed.
