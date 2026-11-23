# 08 Distribution

**Decided:** factoryctl lives in its own repository in the Consultologist organisation; GitHub Actions
builds and releases it; it installs from an apt repository, so that making, building, releasing,
downloading and using are one pipeline. **Proposed:** the details below.

## The pipeline

```
 a PR merged into main          a tag vX.Y.Z pushed (by the owner)
        │                                  │
        ▼                                  ▼
   CI: fmt, clippy,               release workflow:
   test, build                      build x86_64 (and arm64) Linux binaries
                                    package .deb files (cargo-deb)
                                    create the GitHub release, attach the .debs and checksums
                                    add the .debs to the apt repository (reprepro)
                                    sign the indexes with the apt key
                                    publish to GitHub Pages ─────▶ apt.consultologist.ai
                                                                        │
                                                       servers: apt update && apt upgrade
```

## The repository

| | Proposed, unless marked |
|---|---|
| name | `Consultologist/factoryctl` (**Decided**) |
| visibility | **Decided:** **private** until it is ready, then public: on GitHub's Free plan, GitHub Pages (the apt repository) and branch rulesets both need a public repository |
| `main` | protected by a ruleset: pull request, required checks, no force push |
| layout | a Cargo workspace or a single crate; `docs/` (these documents); `.github/workflows/` |
| licence | to decide ([10](10-open-questions.md)) |

## CI (on every pull request)

- `cargo fmt --check`
- `cargo clippy -- -D warnings`
- `cargo test` (the gate and guard tables of [06](06-safety.md))
- a `.deb` build, so packaging breaks show before a release

## Releases

- **Versioning: semantic versioning** (`v0.1.0`, …), **Decided (2026-11-23)**, over the date-based
  tags the app uses: servers compare versions through apt, and a breaking change should be visible
  in the number before anyone upgrades ([below](#what-counts-as-breaking)).
- **Tags are the owner's**, one per release, on `main`. GitHub immutable releases mean a tag can
  never be reused: a fix is a new version.
- **Targets:** `x86_64-unknown-linux-gnu` (the M39 server). `aarch64` if an ARM server is ever used
  ([10](10-open-questions.md)).
- **Release assets:** the `.deb` per architecture, a plain binary per architecture, and
  `SHA256SUMS`.

## The `.deb`

Built with `cargo-deb`. It installs:

| Path | What |
|---|---|
| `/usr/bin/factoryctl` | the binary, root-owned |
| `/etc/factoryctl/builds/` | created empty, root-owned (configs go here) |
| `/usr/share/doc/factoryctl/` | the README, these docs, the licence |
| `/usr/share/bash-completion/completions/factoryctl` | completions (proposed) |
| `/usr/share/factoryctl/factoryctl-session.socket` and `factoryctl-session@.service` | the templates of the session service; `factoryctl init` writes each build's socket and service from them into `/etc/systemd/system/` ([07](07-build-server.md#the-session-service)) |
| `/var/lib/factoryctl/` | created empty, root-owned `0700`: the baselines of the session service's root step |

The package also creates the system group `factoryctl-drivers` (in its `postinst`), whose members may open the session socket. It does not create the accounts, add anyone to the group, or write or enable a build's socket: those are the admin's steps (`factoryctl init` and what `factoryctl setup` prints).

**Depends:** `git`, `gh` (the GitHub CLI package, from GitHub's own apt repository), `openssh-client`.
**Recommends:** `jq` (only for people's own use; factoryctl parses JSON itself). Claude Code is not a
Debian package; `doctor` checks for it instead.

## The apt repository

**Proposed:** static files on GitHub Pages, at `apt.consultologist.ai`.

- **Tooling:** `reprepro` keeps the pool and the indexes; the release workflow adds the new `.deb`s
  and pushes the result to a `gh-pages` branch (or a Pages artifact).
- **Signing:** a GPG key used **only** for the apt repository, its private half an Actions secret
  in a `release` environment (so only the release workflow can use it), its public half published at
  `https://apt.consultologist.ai/key.gpg`. Not the owner's commit-signing key and not the build
  server's.
- **Suite and component:** `stable main`.
- **DNS:** one `CNAME` record, `apt.consultologist.ai` → `consultologist.github.io`, and the custom
  domain set on the Pages site with HTTPS enforced. This is the owner's step.

**Installing on a server:**
```bash
curl -fsSL https://apt.consultologist.ai/key.gpg | sudo tee /etc/apt/keyrings/consultologist.gpg >/dev/null
echo "deb [signed-by=/etc/apt/keyrings/consultologist.gpg] https://apt.consultologist.ai stable main" \
  | sudo tee /etc/apt/sources.list.d/consultologist.list
sudo apt update && sudo apt install factoryctl
```
After that, a new release arrives with `apt upgrade`, run by the admin user.

**Why not a PPA:** a Launchpad PPA lives on Launchpad's domain (so it cannot be
`ppa.consultologist.ai`) and builds from source on Launchpad's servers, which is awkward for a Rust
program with crates to vendor. A signed apt repository of our own gives the same `apt install`.

## Upgrading during a build

### What counts as breaking

**Decided (2026-11-23).** factoryctl's public interface is what an admin, a script or an adapter
relies on. A release that breaks it raises the major number; one that adds to it raises the minor
number; a fix raises the patch number.

| What | Breaking (major) | Not breaking (minor or patch) |
|---|---|---|
| **The config** ([05](05-configuration.md)) | a key removed, renamed or changed in meaning; a new required key; a new `format` number. Every setting is required, so in practice a config change is major | none in practice |
| **Commands and options** ([04](04-commands.md)) | a command, mode or option removed or renamed, or its meaning changed | a new command, mode or option |
| **Exit codes** | a code's meaning changed | a new code for a new situation |
| **`events` and `--json` output** | a field removed or changed in meaning: the stream's `format` goes up, and so does the major number | a new field or event (`format` stays) |
| **The guard and the gate** | a rule that starts **allowing** what it refused | a rule that refuses more: safer, but it can stop a build, so the release notes say so and it is installed between builds |
| **The managed settings and unit templates** | a change the admin must apply again (`init`) | none |

- **Before 1.0, the minor number does the major number's job:** `0.2.0` for a breaking change,
  `0.1.1` for a fix. Semantic versioning allows anything in a `0.x` minor release; factoryctl uses
  the stricter reading. **1.0** is the release the first build after M39 has run on.
- **Three version numbers, each moving on its own:** the tool's (semantic), the config's `format`
  and the event stream's `format`. A new config `format` always comes with a major release; most
  releases change neither format. `factoryctl version --json` and `factoryctl info` show all three
  ([04](04-commands.md#factoryctl-version---json)).

An upgrade replaces `/usr/bin/factoryctl` while a driver may be running. The running driver keeps the
old binary in memory and is unaffected; the **guard** is started fresh for every tool call, so it
switches to the new version at once. A release that changes the guard's rules or the config format
should therefore be installed between builds, or at a planned stop (`factoryctl stop area <build>`). The release
notes say when that applies.
