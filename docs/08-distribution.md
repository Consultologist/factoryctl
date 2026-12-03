# 08 Distribution

**Decided:** factoryctl lives in its own repository in the Consultologist organisation; GitHub Actions
builds and releases it; a second repository, `Consultologist/packages`, publishes it as an apt
repository, so that making, building, releasing, downloading and using are one pipeline. The details
below are as built (plan 5).

## The pipeline

Two repositories. factoryctl's releases are **fetched** by the packages repository, which holds the
signing key: a project holds no key and no write access to it.

```
 Consultologist/factoryctl                              Consultologist/packages (public, MIT)
 ─────────────────────────                              ─────────────────────────────────────
 a PR merged into main                                  publish workflow, daily and on demand
        │                                               (`gh workflow run publish --repo
        ▼                                                Consultologist/packages`):
   CI: fmt, clippy, test,                                 fetch every listed project's releases
   the .deb built and installed                           check each .deb's `Package:` name and the
   in a fresh Ubuntu 26.04                                release's SHA256SUMS; refuse anything else
                                                          rebuild the whole index from nothing
 a tag vX.Y.Z pushed (the owner's, on main)               sign it with the apt key
        │                                                 publish to GitHub Pages
        ▼                                                         │
   release workflow: refuses a tag that is not                    ▼
   v<Cargo.toml version> or not on main; makes a    packages.consultologist.ai
   draft, uploads the assets, publishes it ────────▶ servers: apt update && apt upgrade
```

## The repository

| | |
|---|---|
| name | `Consultologist/factoryctl` (**Decided**) |
| visibility | **Decided:** public (made public by the owner on 2026-11-28). The publish workflow in `packages` reads this repository's releases with its own `GITHUB_TOKEN`, which cannot list another repository's private releases; and on GitHub's Free plan branch rulesets need a public repository |
| licence | **Decided (2026-11-28):** `AGPL-3.0-or-later` (`LICENSE`) |
| `main` | protected by a ruleset: pull request, required checks, no force push |
| layout | a single crate; `docs/` (these documents); `packaging/` (what the `.deb` installs); `scripts/build-deb.sh`; `.github/workflows/` |

## CI (on every pull request)

- `cargo fmt --check`
- `cargo clippy --all-targets -- -D warnings`, with and without `--features panic-test`
- `cargo test`, with and without `--features panic-test` (the gate and guard tables of [06](06-safety.md))
- the `package` job: `scripts/build-deb.sh` builds the `.deb` (cargo-deb 3.8.0), and `tests/package/`
  installs it in a fresh `ubuntu:26.04` container and checks it row by row (install, reinstall, remove,
  purge, the folders' modes), so packaging breaks show before a release. A third container installs
  0.1.0, built from the `v0.1.0` tag by `tests/package/build-0.1.0.sh`, and checks that the upgrade
  is refused while a driver or session runs and works when none does

## Releases

- **Versioning: semantic versioning** (`v0.1.0`, …), **Decided (2026-11-23)**, over the date-based
  tags the app uses: servers compare versions through apt, and a breaking change should be visible
  in the number before anyone upgrades ([below](#what-counts-as-breaking)).
- **Bumping the version** means a new first entry in `packaging/changelog` (`factoryctl (<version>-1) …`)
  in the same change as `Cargo.toml`'s `version`; a test (`tests/packaging.rs`) fails when they differ.
- **Tags are the owner's**, one per release, on `main`. GitHub immutable releases mean a tag can
  never be reused: a fix is a new version.
- **The release workflow refuses before making anything** when the tag is not `v<Cargo.toml
  version>`, or when the tagged commit is not on `main`. It makes a draft, uploads every asset, then
  publishes, because immutable releases accept no assets later.
  **If a run fails after the draft was made,** nothing is published: delete the draft
  (`gh release delete vX.Y.Z --yes`; the tag stays) and re-run the workflow on the tag. One run per
  tag at a time (a `concurrency` group).
- **Targets:** `x86_64-unknown-linux-gnu` (the M39 server) only; an arm64 package only if an ARM
  server is ever used ([10](10-open-questions.md)).
- **Release assets:** `factoryctl_<version>-1_amd64.deb` (cargo-deb's name),
  `factoryctl-<version>-x86_64-linux` (the stripped binary) and `SHA256SUMS`.

## The `.deb`

Built with `cargo-deb` (3.8.0) by `scripts/build-deb.sh`; the metadata is `[package.metadata.deb]`
in `Cargo.toml` and the files are under `packaging/`. Maintainer: `Consultologist
<noreply@consultologist.ai>`. It installs:

| Path | What |
|---|---|
| `/usr/bin/factoryctl` | the binary, root-owned |
| `/usr/lib/systemd/user/factoryctl-driver@.service` | the driver's user unit ([04](04-commands.md)); it is not enabled |
| `/usr/lib/sysusers.d/factoryctl.conf` | `g factoryctl-drivers -`: the system group whose members may open the session socket; `postinst` applies it |
| `/usr/lib/tmpfiles.d/factoryctl.conf` | the folders, each made once and never changed after (the `:` before the mode and group limits them to creation): `/etc/factoryctl` and `/etc/factoryctl/builds` (`0755 root:root`), `/var/lib/factoryctl` (`0700 root:root`, the baselines of the session service's root step), `/etc/factoryctl/credentials` (`0710 root:factoryctl-drivers`) and `/etc/factoryctl/claude-code` (`0755 root:root`, the builds' managed settings folders, 0.2.0) |
| `/usr/share/man/man1/factoryctl*.1` | 40 man pages, one per command and mode, generated from `clap` (`clap_mangen`); a test fails when a subcommand has none |
| `/usr/share/bash-completion/completions/factoryctl`, `/usr/share/zsh/vendor-completions/_factoryctl`, `/usr/share/fish/vendor_completions.d/factoryctl.fish` | completions (`clap_complete`); the hidden `session` and `guard` are left out |
| `/usr/share/doc/factoryctl/` | the README, `copyright` (cargo-deb installs the `LICENSE` file under that name) and `docs/` (these documents) |
| `/usr/share/doc/factoryctl/examples/` | reference copies of the session service's socket and service templates, with a `README` saying so. **`init units` does not read them:** it renders from the templates compiled into the binary, so a package file cannot change what a build's units say |

**No folder is shipped in the `.deb`.** cargo-deb 3.8.0 cannot ship empty directories, so the
`tmpfiles.d` file makes all five, which means `dpkg -S` does not name them. The credentials folder
needs its group to exist before it is made, which `postinst` arranges (sysusers first, then
tmpfiles). An existing folder, such as an old `0700` credentials folder, is never widened by an
upgrade: that stays `init credentials`' job, after its entry check.

The package **does** what it owns: the group, the folders, and the files in place. It **does not**
create the accounts, put anyone in the group, put credentials anywhere, or write or enable a build's
units: those are the admin's steps (`factoryctl init` and what `factoryctl setup` prints). It does
not use cargo-deb's `systemd-units` table either, which would also enable and start units.

**Depends:** `$auto` (the libraries the binary links, `libc6`), `git`, `gh` (the GitHub CLI package,
from GitHub's own apt repository), `openssh-client`, `procps`, `systemd`, `debconf`.
**Recommends:** `jq` (only for people's own use; factoryctl parses JSON itself). Claude Code is not a
Debian package; `doctor` checks for it instead.

**Removing and purging.** Removing the package keeps the admin's data. A purge asks a debconf
question, `factoryctl/purge-data` (boolean, default no, asked at every purge), whose text lists the
paths and says it deletes the build configs, the tokens and keys, and the baselines, and that the
rendered units in `/etc/systemd/system/`, the accounts and the driver's state are not touched.

- **No, or no terminal** (`DEBIAN_FRONTEND=noninteractive`): `postrm` prints what it kept and how to
  remove it: `factoryctl: kept /etc/factoryctl, /var/lib/factoryctl and the group
  factoryctl-drivers.` then `To remove them: sudo rm -r /etc/factoryctl /var/lib/factoryctl && sudo
  groupdel factoryctl-drivers`.
- **Yes:** it removes nothing while any `factoryctl` process runs (a run in progress), and says so.
  Otherwise it removes `/etc/factoryctl` and `/var/lib/factoryctl`, and the group only after both
  folders are gone, and prints what it removed.
- The messages go to standard error: under debconf, standard output is the pipe to the frontend.

## The packages repository

**Decided (2026-11-28):** a separate public repository, `Consultologist/packages` (MIT), owns the
apt repository, served as static files by GitHub Pages at **`packages.consultologist.ai`** (DNS and
the domain's verification are done). Other projects of the organisation can be listed there later.

- **Publishing fetches, and runs daily and on demand** (a `schedule` and a `workflow_dispatch`).
  After a tag, the owner runs `gh workflow run publish --repo Consultologist/packages`, or waits for
  the daily run. There is no signal from factoryctl: a project holds no write access to `packages`.
  A signal from the release (a `repository_dispatch`, a token or a GitHub App) is recorded for a
  later version in `TODO/v2/release-signal.md`.
- **What it checks:**
  - Each listed project is fetched with its allowed package names. A `.deb` whose `Package:` field is
    not on that project's list is refused.
  - So is any file whose checksum is not in the release's `SHA256SUMS`.
  - Draft and pre-release releases are ignored.
  - Any refusal fails the whole run, so the live site is never replaced by a partial one.
  - The index is rebuilt from nothing on every run, from every release.
- **Signing:** a GPG key used **only** for the apt repository: an RSA 4096 primary key that only
  certifies and stays offline, with an RSA 4096 signing subkey that is the only secret in CI. Both
  expire in two years (note the date: the key is the only way to publish, and a renewal needs the
  offline primary). apt on Ubuntu 26.04 (3.2.1) depends on `gpgv` and asserts
  `>=rsa2048,ed25519,ed448`. The subkey's secret is the secret `APT_SIGNING_KEY` of the
  `github-pages` environment of `Consultologist/packages`, restricted to `main`. **The digest:** it is
  chosen by the gpg process that signs, so the publish workflow writes `personal-digest-preferences
  SHA512` and `cert-digest-algo SHA512` to the `gpg.conf` of the `GNUPGHOME` it signs in, and its
  test checks the digest of the detached signature (`gpg --list-packets Release.gpg` shows `digest
  algo 10`; `gpg --list-packets` on the clearsigned `InRelease` stops before its signature, so for
  `InRelease` use `gpg --verbose --verify InRelease` with `key.gpg` imported, which prints `digest
  algorithm SHA512`). Both were confirmed on the first publish (2026-11-28). The
  public half, `key.gpg` (unarmored), is exported by the publish workflow from that keyring and
  published with the site: nothing for the owner to upload. Not the owner's commit-signing key and
  not the build server's.
- **Suite and component:** `stable main`.

**Installing on a server** (this is `factoryctl setup`'s first step; `gh` first, since the package
depends on it):
```bash
# GitHub's lines for gh, from https://github.com/cli/cli/blob/trunk/docs/install_linux.md (checked 2026-11-28),
# without that page's last two lines (apt update, apt install gh), which the last line here does.
(type -p wget >/dev/null || (sudo apt update && sudo apt install wget -y)) \
	&& sudo mkdir -p -m 755 /etc/apt/keyrings \
	&& out=$(mktemp) && wget -nv -O$out https://cli.github.com/packages/githubcli-archive-keyring.gpg \
	&& cat $out | sudo tee /etc/apt/keyrings/githubcli-archive-keyring.gpg > /dev/null \
	&& sudo chmod go+r /etc/apt/keyrings/githubcli-archive-keyring.gpg \
	&& sudo mkdir -p -m 755 /etc/apt/sources.list.d \
	&& echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/githubcli-archive-keyring.gpg] https://cli.github.com/packages stable main" | sudo tee /etc/apt/sources.list.d/github-cli.list > /dev/null

curl -fsSL https://packages.consultologist.ai/key.gpg | sudo tee /etc/apt/keyrings/consultologist.gpg >/dev/null
echo "deb [signed-by=/etc/apt/keyrings/consultologist.gpg] https://packages.consultologist.ai stable main" | sudo tee /etc/apt/sources.list.d/consultologist.list
sudo apt update && sudo apt install factoryctl
```
After that, a new release arrives with `apt upgrade`, run by the admin user.

**Why not a PPA:** a Launchpad PPA lives on Launchpad's domain (so it cannot be
`ppa.consultologist.ai`) and builds from source on Launchpad's servers, which is awkward for a Rust
program with crates to vendor. A signed apt repository of our own gives the same `apt install`.

### The owner's steps to the first release

Nothing here can be done by an agent: each needs the owner's account, key or word.

1. **Make the key** on the laptop. Use a passphrase for the primary, and let gpg ask for it:
   ```bash
   gpg --quick-generate-key "Consultologist packages" rsa4096 cert 2y
   gpg --list-keys --with-colons "Consultologist packages"   # the fpr line is <fingerprint>
   gpg --quick-add-key <fingerprint> rsa4096 sign 2y
   ```
   The digest is not chosen here (see Signing above).
2. **Back up the primary and take it off the laptop:**
   - `gpg --armor --export-secret-keys <fingerprint> > apt-primary.asc`. The export stays protected
     by the key's passphrase, but put it on a medium that is itself encrypted and kept offline,
     together with the revocation certificate gpg wrote when it made the key, under
     `~/.gnupg/openpgp-revocs.d/<fingerprint>.rev`. Keep the two together. Without the primary,
     nothing can renew, replace or revoke the subkey.
   - Step 5 imports `apt-primary.asc`; once step 5 is done, and the backup is checked, `shred -u` it
     and run `gpg --delete-secret-keys <fingerprint>` on the laptop. That removes the primary's and the
     subkey's secrets from the keyring; the public key stays. When a subkey must be renewed or
     revoked, import the backup again (`gpg --import`), do it, and delete the secrets again.
3. **Set Pages' source to GitHub Actions**, with the domain `packages.consultologist.ai`. This is
   what creates the `github-pages` environment, which the next two steps need (the API answers 404
   for an environment that does not exist yet, *to verify*; if the environment is not in the
   repository's Settings after this step, create it with `gh api -X PUT
   repos/Consultologist/packages/environments/github-pages`).
4. **Restrict the `github-pages` environment to `main`** (a deployment branch rule), in
   `Consultologist/packages`.
5. **Put only the signing subkey's secret in CI,** with no passphrase on that export, since the
   workflow signs unattended. Do it in a throwaway `GNUPGHOME` on a tmpfs, so that the primary's
   passphrase is never removed: `tmp=$(mktemp -d -p /dev/shm); export GNUPGHOME=$tmp`, import the
   primary's secret there (`gpg --import apt-primary.asc`), run `gpg --edit-key <fingerprint>`,
   `passwd` and enter the old passphrase, then **leave the new one empty** and confirm (a batch call
   with `--pinentry-mode loopback --passphrase ''` is refused with "No passphrase given", checked with
   GnuPG 2.4.7, so this is done with the pinentry). Then:
   ```bash
   gpg --export-secret-subkeys --armor <subkey-id>! > apt-subkey.asc
   gh secret set APT_SIGNING_KEY --env github-pages --repo Consultologist/packages < apt-subkey.asc
   shred -u apt-subkey.asc
   gpgconf --homedir "$tmp" --kill gpg-agent
   find "$tmp" -type f -exec shred -u {} +
   rm -r "$tmp"
   ```
   `<subkey-id>` is the `ssb` line's id from `gpg --list-secret-keys --with-subkey-fingerprint`; the
   `!` selects exactly that subkey. After `passwd`, the throwaway home holds the key with no
   passphrase, so the agent is stopped first (it would hold files open and keep keys in memory) and
   every file is shredded, not just unlinked. *To verify* by the owner
   before relying on it: in an empty `GNUPGHOME`, import the file and run `gpg --pinentry-mode error
   --local-user <subkey-id>! --clearsign` on a file; it must sign without asking for anything.
6. **Merge both pull requests** (factoryctl's and `packages`'). Do not run the publish workflow
   yet: with no release it fails by design ("no source yielded any package"), and nothing is
   deployed.
7. **Tag `v0.1.0` on `main`** (`git tag -s v0.1.0`), push the tag, and when the release is made run
   the publish workflow by hand (`gh workflow run publish --repo Consultologist/packages`).
   **Then enforce HTTPS** in Pages: the certificate exists only once the site has been published at
   the domain, so the option is not there before this first successful publish.
8. **Install on the server** with `setup`'s first step, then run the server checks 1, 3, 4 and 5 of
   `TODO/2026-11-27-plan-4d-carried.md` (the `PrivateDevices=yes` session check first).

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

### Upgrading: stop every build first

**Decided (2026-12-01).** An upgrade would replace `/usr/bin/factoryctl` under a running build: the
**guard** is started fresh for every tool call, so it would switch to the new version at once and
refuse configs the new version no longer reads, while the old driver, still in memory, could start new
sessions under the old gate. So from 0.2.0 the package's `preinst` refuses an upgrade (and a
reinstall) while any factoryctl driver or session runs:

- every process whose executable is `/usr/bin/factoryctl` (or that file, since replaced) and whose
  first argument not starting with `-` is `run` or `session` (`--color`'s separate value is skipped);
- and, where systemd runs, every active `factoryctl-session-<build>@….service`; if `systemctl`
  cannot answer, the upgrade is refused.

It prints each one found (process id, user, `run` or `session` and the build name, or the unit)
and exits 1; apt leaves the installed version as it was, and nothing is changed. Nothing else from a
command line or from `systemctl` is printed, since anyone can put terminal escapes in a command line:
a build name, user or unit made of other characters than a build name's (or too long) is shown as
`?`. A first install is not checked. Before
`apt upgrade`, stop every build, as its driver user:

```
factoryctl stop abort <build>
systemctl --user stop factoryctl-driver@<build>    # for a background run
```

then upgrade, and start the builds again. The 0.1.0 package has no such check: the upgrade *from*
0.1.0 is checked by the new package's `preinst`, so it applies already. The release's changelog entry
repeats this.

### Upgrading from 0.1.0 to 0.2.0: each build's managed settings

0.2.0 moves the guard's hook from the server's `/etc/claude-code/managed-settings.json` into each
build's own file, mounted in its sessions only (0.2.0's Task 7,
[06](06-safety.md#5-the-sessions-read-only-trusted-settings)). **Do not run setup's managed
settings step on 0.1.0; install 0.2.0 first.** A server where 0.1.0's step ran needs, with no
build running:

1. `sudo factoryctl init settings <build>` for each build.
2. `sudo factoryctl init units <build>` for each build, then `sudo systemctl daemon-reload`.
3. `sudo factoryctl doctor <build>`.
4. By hand, remove factoryctl's keys from `/etc/claude-code/managed-settings.json`, keeping any of
   the admin's own (`doctor`'s `old settings` row says while the hook is still there). Nothing
   removes them automatically.

Until steps 1 and 2 are done, sessions are refused, never unguarded: a missing build file stops
the unit (`226/NAMESPACE`), and an old unit without the mount is refused by the same-file check.
The release's changelog entry repeats these steps.
