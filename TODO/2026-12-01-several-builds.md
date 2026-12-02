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
