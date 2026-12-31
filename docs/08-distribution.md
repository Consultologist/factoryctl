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
  0.1.0, built from the `v0.1.0` tag by `tests/package/build-release.sh v0.1.0`, and checks that the upgrade
  is refused while a driver or session runs and works when none does, and (`upgrade_from_0_1_0`)
  that a 0.1.0 server's build config, credentials, baseline, group and server-wide
  `/etc/claude-code/managed-settings.json` come through the upgrade unchanged. A fourth container
  installs 0.2.0 (`build-release.sh v0.2.0`), checks the same refusal and (`upgrade_from_0_2_0`) that a
  0.2.0 server's format-2 build config, credentials folder, baseline and build managed settings
  come through unchanged. A fifth installs 0.2.1 (`build-release.sh v0.2.1`), checks the same
  refusal and (`upgrade_from_0_2_1`) that a 0.2.1 server's format-2 build config, credentials folder,
  format-3 baseline and build managed settings come through to the new version unchanged. A
  sixth installs 0.2.2 (`build-release.sh v0.2.2`), checks the same refusal and
  (`upgrade_from_0_2_2`) that a 0.2.2 server's accounts, format-2 build config, credentials folder,
  format-3 baseline, managed settings and session units come through unchanged; then that `doctor`
  names the config's conversion, and once the config is converted, `init tool`; and that 0.3.0's
  `init units` and `init settings` find the units and the managed settings unchanged
  ([below](#upgrading-from-022-to-030)). A seventh installs 0.3.0 and an eighth 0.4.0, each with
  the same refusal and its server's files coming through unchanged, then what that upgrade asks
  for ([0.3.0 to 0.4.0](#upgrading-from-030-to-040),
  [0.4.0 to 0.5.0](#upgrading-from-040-to-050)). `tests/package/README.md` lists every row.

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
| `/usr/lib/tmpfiles.d/factoryctl.conf` | the folders, each made once and never changed after (the `:` before the mode and group limits them to creation): `/etc/factoryctl` and `/etc/factoryctl/builds` (`0755 root:root`), `/var/lib/factoryctl` (`0700 root:root`, the baselines of the session service's root step), `/etc/factoryctl/credentials` (`0710 root:factoryctl-drivers`) and `/etc/factoryctl/claude-code` (`0755 root:root`, the builds' managed settings folders, 0.2.0); and, made and repaired at every boot and every `systemd-tmpfiles --create` (no `:`), the server lock that lets one build run at a time (0.4.0): `/run/factoryctl-drivers` (`1770 root:factoryctl-drivers`) and `server.lock` in it (`0660 root:factoryctl-drivers`) |
| `/usr/share/man/man1/factoryctl*.1` | 40 man pages, one per command and mode, generated from `clap` (`clap_mangen`); a test fails when a subcommand has none |
| `/usr/share/bash-completion/completions/factoryctl`, `/usr/share/zsh/vendor-completions/_factoryctl`, `/usr/share/fish/vendor_completions.d/factoryctl.fish` | completions (`clap_complete`); the hidden `session` and `guard` are left out |
| `/usr/share/doc/factoryctl/` | the README, `copyright` (cargo-deb installs the `LICENSE` file under that name) and `docs/` (these documents) |
| `/usr/share/doc/factoryctl/examples/` | reference copies of the session service's socket and service templates, with a `README` saying so. **`init units` does not read them:** it renders from the templates compiled into the binary, so a package file cannot change what a build's units say |

**No folder is shipped in the `.deb`.** cargo-deb 3.8.0 cannot ship empty directories, so the
`tmpfiles.d` file makes all five (and the server lock's folder and file), which means `dpkg -S` does not name them. The credentials folder
needs its group to exist before it is made, which `postinst` arranges (sysusers first, then
tmpfiles). An existing folder, such as an old `0700` credentials folder, is never widened by an
upgrade: that stays `init credentials`' job, after its entry check.

The package **does** what it owns: the group, the folders, and the files in place. It **does not**
create the accounts, put anyone in the group, put credentials anywhere, or write or enable a build's
units: those are the admin's steps (`factoryctl init` and what `factoryctl setup` prints). It does
not use cargo-deb's `systemd-units` table either, which would also enable and start units.

**Depends:** `$auto` (the libraries the binary links, `libc6`), `git`, `gh` (the GitHub CLI package,
from GitHub's own apt repository), `openssh-client`, `procps`, `systemd`, `acl` (`init checkouts` sets ACLs),
`curl` (`stage config` and `init checkouts` read GitHub's host keys; 0.5.0), `debconf`.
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

## Installing a build

The order on a server with the package installed; `factoryctl setup <build>` prints every step with
its commands and checks ([04](04-commands.md#factoryctl-setup-build)). Since 0.5.0 it is shorter:
one command clones the repositories, the units reload themselves, the template starts from a seed
and the rulesets are printed.

1. `sudo factoryctl init config ask <build>` (or `config file`), then `init accounts`.
2. The admin's sudo, SSH, `safe.bareRepository` and Claude Code (`setup`'s steps 4 to 7).
3. `sudo factoryctl init credentials <build>`, and the tokens and keys it lists.
4. `sudo factoryctl init checkouts <build>`: the repositories cloned and the driver's read access
   (0.5.0, #143).
5. `sudo factoryctl init settings <build>`, then `sudo factoryctl init units <build>` (it reloads
   systemd, 0.5.0, #145), then `sudo systemctl enable --now factoryctl-session-<build>.socket`.
6. Once per server: `sudo factoryctl init tool` (it reloads systemd), then `sudo systemctl enable
   --now systemd-journald@factoryctl.socket`.
7. As the driver user, `factoryctl stage config <build>` (with no template it seeds the files,
   0.5.0, #144); fill `<name>`, `<email>`, `<signing key>` and `<model>` in the staged copy, then
   `factoryctl accept config <build>`.
8. As the owner, the `gh api -X POST repos/<repo>/rulesets` commands `setup` prints (0.5.0, #146).
9. `sudo factoryctl doctor <build>`, then `factoryctl run background <build>`.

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
- **Four version numbers, each moving on its own:** the tool's (semantic), the build config's
  `format`, the event stream's `format` and, from 0.3.0, the `format` of the tool's own settings
  (`/etc/factoryctl/factoryctl.toml`). A new config `format` always comes with a major release; most
  releases change no format. `factoryctl version --json` shows all four
  ([04](04-commands.md#factoryctl-version---json)); `factoryctl info` shows the tool's version.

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
`apt upgrade`, stop every build whose driver is running, as its driver user (for a build with no
driver running, `stop abort` asks first whether to set the stop: answer no):

```
factoryctl stop abort <build>
systemctl --user stop factoryctl-driver@<build>    # for a background run
```

then upgrade, and start the builds again. The 0.1.0 package has no such check: the upgrade *from*
0.1.0 is checked by the new package's `preinst`, so it applies already. The release's changelog entry
repeats this.

**Between areas, and every build (0.4.0).** An area can last days, and the upgrade is refused while
a driver runs, so upgrade between areas: since 0.4.0 `doctor`'s `builds` row is a `!` while the
build has an area in progress (the area its `driver.json` names, not yet built). Each build's
`doctor` sees only its own build's area, since one driver user cannot read another's state: before
an upgrade, run `sudo factoryctl doctor <build>` for every installed build.

**A release that drops a tested Claude Code version** (0.4.0, #86): a build whose `[sessions]
claude_version` the new release does not list has a config that no longer loads, so its guard
refuses every call and every other build stops (`builds_clash`, naming that config) until it names
a version the release lists. Read the release's notes, and change such a build's version first
([below](#upgrading-from-030-to-040), "Changing a build's Claude Code version later"). factoryctl
does not warn of it before the upgrade yet.

### Upgrading from 0.1.0 to 0.2.0

0.2.0 changes what a build's config, its template and the server must hold. A 0.1.0 server that is
upgraded without these steps is refused, never unguarded: a config 0.2.0 cannot load stops `run`,
`doctor` and the guard (which then refuses every tool call), and a session is refused by its unit
or the root step. Do them in this order; each was checked against 0.2.0's code. The release's
changelog entry (`/usr/share/doc/factoryctl/changelog.Debian.gz`) repeats them.

**Before `apt upgrade`** (0.1.0 still installed):

1. **Stop every build** ([above](#upgrading-stop-every-build-first)); the new package's `preinst`
   refuses the upgrade while a `run`, a `session` or an active session unit is found.
2. **One build's config per server.** 0.2.0 runs only the build whose config is the only file in
   `/etc/factoryctl/builds` (`several_builds`; `doctor`'s `one build` row): move the others' configs
   out of the folder (keep them elsewhere). (0.2.0 to 0.3.0 only: 0.4.0 allows several again, kept
   apart, one running at a time.)
3. **Rename `[doctor] checks`.** 0.2.0 refuses a check whose name is not 1 to 40 characters of
   `a-z`, `0-9` and `-` (`playwright browser` becomes `playwright-browser`), that takes one of
   factoryctl's own row names (`claude login`, `gh login`, `signing`, `organisation policy`), or that
   is given twice, and a check whose `fix` is more than one line or holds a control character
   (`src/config/validate.rs`). 0.1.0 loads the new names too, so do this **before** the upgrade:
   otherwise the config does not load after it, and the guard refuses every call until it is fixed.
4. **Check the rest of the config against 0.2.0's new rules**, which 0.1.0 also accepts:
   `[areas] issue_title_prefix` must follow every `{area}` with a character that is not a letter,
   digit, `_` or `-` (such as `:`), and no area's expanded prefix may begin another's;
   `[sessions] claude_args` may not hold `--bare` or `--input-format`; a `[home] read_only_binds`
   source may not be `/` nor be, hold or lie in `/run`, `/var/run`, `/proc`, `/sys`, `/dev`, `/tmp`,
   `/etc/factoryctl` or `/etc/claude-code`.

**After `apt upgrade`**, before any build starts again:

5. **The new required keys.** Add to the build's config (0.1.0 refuses them, so only now):
   - `[gate] session_account`: the GitHub login of the sessions' token (the machine account), never
     `[gate] owner`. A ruling counts as read only from a receipt this account posted.
   - `[sessions] limit_wait_hours`: from 1 to 720, the most one area waits in all on usage limits,
     outages and sign-in retries (fctest uses 192).
   - `format = 2`. 0.2.0 refuses a `format = 1` config with one message naming these two keys
     and `format = 2`.
   - `[home] playwright_browsers_path`, only if the build uses Playwright (step 6).
   Then `sudo factoryctl doctor <build>`'s `config` row must pass.
6. **`PLAYWRIGHT_BROWSERS_PATH` leaves the template.** 0.1.0's docs set it in the template's
   `.claude/settings.json` `env`; 0.2.0's root step refuses any `env` name there. Move the browsers to
   a root-owned folder outside the build user's home (for example `/opt/ms-playwright`, nothing in it
   writable by group or others), name it in `[home] playwright_browsers_path`, and step 9 writes it
   into the session's unit as `PLAYWRIGHT_BROWSERS_PATH`. `doctor`'s `playwright browsers` row checks
   it.
7. **Trim the template** (setup's step "The template, and its first baseline", 13, or 14 when
   the caches step is printed, from 0.3.0): as the driver user, `factoryctl stage config
   <build>`, then in the staged copy leave in `.claude/settings.json` only `model` (a string), with no
   `env` and no `enabledPlugins` (the build's managed settings enable `[guard] plugins`); in
   `.claude.json` only `hasCompletedOnboarding` and `projects.<checkout>.hasTrustDialogAccepted`;
   no other `.json` file directly in `.claude/` and no `.config/anthropic/`. Then `factoryctl accept
   config <build>` (its root half needs the admin, as before). The root step refuses any other key,
   naming it, never its value.
8. **Claude Code from Anthropic's apt package, a tested version, held** (setup's step 7,
   [07](07-build-server.md#claude-code)): 0.2.0 starts a session only when the installed `claude`
   is one of the versions it was tested with (`factoryctl version` lists them; the `claude_version`
   stop names the `sudo apt install claude-code=<version>` and `sudo apt-mark hold claude-code` to
   run). Remove `/usr/local/bin/claude` (`sudo rm`) if 0.1.0's step put a copy there and nothing
   else uses it: the session's `PATH` puts `/usr/local/bin` first. Naming `claude-code` in `apt
   install` or `apt upgrade`, with or without `=<version>`, asks once and then changes it and drops
   the hold (seen in a container, 2026-12-03): never name it without `=<version>` of a listed
   version, and after any deliberate change hold it again, `sudo apt-mark hold claude-code`.
9. **Each build's managed settings, then its units**, in that order (below): `sudo factoryctl init
   settings <build>`, which writes the build's own managed settings, now with
   `forceRemoteSettingsRefresh: true` (`doctor`'s `managed settings` row fails until it is run);
   `sudo factoryctl init units <build>` (the units gain the settings' mount,
   `RestrictNamespaces=~user`, the user-manager lines and `PLAYWRIGHT_BROWSERS_PATH`); then `sudo
   systemctl daemon-reload`. Until then the build's sessions are refused. If 0.1.0's managed
   settings step (its step 11) was run, also remove factoryctl's keys from the server's
   `/etc/claude-code/managed-settings.json` by hand ([below](#each-builds-managed-settings)).
10. **SSH: only the driver user, from `localhost`** (setup's step 5). 0.2.0's `doctor` `ssh` row
    fails unless sshd provably turns the build user away (`AllowUsers` naming only
    `<driver>@127.0.0.1`, `<driver>@::1` or `<driver>@localhost`, or sshd not installed); a 0.1.0
    server needs that step before `doctor` passes. Run `factoryctl setup <build>` and follow step 5:
    it looks first, keeps a copy and prints the line that puts it back.
11. **User namespaces** (setup's step 11, the session units): the read-only look `sysctl
    kernel.apparmor_restrict_unprivileged_userns` applies to a server already set up too. `= 1` is
    expected; if it is 0 or missing, see [07](07-build-server.md#user-namespaces-stay-restricted)
    before running a build. No `doctor` row checks it.
12. **No user manager for the build user.** 0.2.0 stops before a session while the build user
    lingers or `user@<uid>.service` is active (`user_manager`): `sudo loginctl disable-linger
    <builder>`, then `sudo loginctl terminate-user <builder>` (`doctor`'s `lingering` row and
    `run`'s `user manager` check say which).
13. **`sudo factoryctl doctor <build>`**: every row passes, then start the build again.

In a build already under way, every owner comment on an unbuilt area's issue is unread again under
0.2.0, so it needs one finished session with a receipt; if someone else ever edited or deleted one
of those comments, the run stops (`comments_changed`) until `factoryctl accept comments <build>
<area>`.

#### Each build's managed settings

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

**Known limits, told with this release:** `limit_wait_hours` caps the minutes spent waiting, not
the time sessions run, so a session that ends as an outage is not counted against
`max_sessions` however long it ran (by design). And since Claude Code ends the same way
when the organisation's settings cannot load and when the token is refused at that fetch, a revoked
token is waited out as an outage, up to `limit_wait_hours`, before the run stops
([06](06-safety.md#failed-sessions-and-the-cap-on-waiting)).

### Upgrading from 0.2.0 to 0.2.1

**Decided** (owner, 2026-12-15, 0.2.1). 0.2.1 changes no config key (`format` stays 2) and no unit.
It changes how a git dir's config is fingerprinted (a branch's upstream, `branch.<name>.remote`
and `.merge`, no longer counts), so the baseline's format is now 3, and a 0.2.0 baseline is
refused until the owner accepts the config once. Never unguarded: until then the root step
refuses every session of the build. With **no build running**:

1. **No build running** ([stop every build](#upgrading-stop-every-build-first)); the `preinst`
   refuses the upgrade while a `run`, a `session` or an active session unit is found.
2. `sudo apt update && sudo apt install factoryctl`. `claude-code` stays held at `2.1.330-1`:
   0.2.1 tests the same single version.
3. `sudo factoryctl doctor <build>`: every row passes except `session service`, which is
   **expected to fail** with the root step's refusal, `the baseline was recorded by factoryctl
   0.2.0 or earlier: run factoryctl accept config <build>`. Where GitHub refuses the driver
   token, `workflow permissions` and `interaction limits` may warn (`!`): check those as the owner.
4. As the driver user, **`factoryctl accept config <build>` once.** Do **not** run `doctor` now
   and do **not** remove the pending request: `doctor`'s `session service` row fails while an
   accept request is pending, by design (it does not connect then).
5. Start the build (`factoryctl run ...`). Its first session's root step compares the 0.2.0
   baseline with the current state, lists every git dir config (the checkout's and each
   worktree's `.git/config`) whose bytes are unchanged since the last accept as `<path>
   (rehashed for format 3)`, names any other change since the last accept as usual (a git dir
   config whose bytes changed included, as `<path> (changed)`), and records a format-3 baseline. Its exact rules are in
   [06](06-safety.md#the-template-and-its-checks); they are not repeated here. Then `doctor`
   passes again (with the same possible `!` rows).

Two outputs change, nothing to do: `rulings` shows a built area's rulings as built, not unread,
and `doctor`'s `workflow permissions` row warns (`!`) when the token's own permissions refuse the
read, so the owner checks it by hand. `setup` prints a `git remote set-url origin
git@<alias>:<repo>.git` after each clone, and the runbook skeleton adds worktrees with `git
worktree add --no-track` and pushes with `git push origin HEAD`.

### Upgrading from 0.2.1 to 0.2.2

**Decided** (owner, 2026-12-16, 0.2.2). 0.2.2 changes no config key (`format` stays 2), no unit and
no baseline format (it stays 3), so there is **no `accept config`** and the root step's baseline
needs no new record. It adds one `doctor` row, `checkout branch`. With **no build running**:

1. **No build running** ([stop every build](#upgrading-stop-every-build-first)); the `preinst`
   refuses the upgrade while a `run`, a `session` or an active session unit is found.
2. `sudo apt update && sudo apt install factoryctl`. `claude-code` stays held at `2.1.330-1`:
   0.2.2 tests the same single version.
3. `sudo factoryctl doctor <build>`: every row passes, the new `checkout branch` row among them
   (the checkout is on the build's `base_branch`). Where GitHub refuses the driver token,
   `workflow permissions` and `interaction limits` may still warn (`!`): check those as the owner.
   If `checkout branch` fails, the checkout was cloned on the repository's default branch (what
   `setup` did before 0.2.2): switch it to `base_branch` as the message says.

Then start the build as usual. Other outputs change, nothing to do: `status` shows an area with no
branch and no pull request as not started, the log's accepted-baseline line says the root step recorded
it before the session, with the time its reply arrived, and `info` and `doctor` leave no `.local/state/gh/` in the current folder.

### Upgrading from 0.2.2 to 0.3.0

**Decided (owner, 2026-12-17, 0.3.0).** 0.3.0 changes the config's format (`format = 3`) and adds
factoryctl's own settings, so the upgrade has steps that 0.2.1 and 0.2.2 did not: the config is
converted by hand, `init tool` writes the server's settings, and two settings are made on GitHub.
Until they are done the build is refused, never unguarded: a `format = 2` config stops `run`,
`doctor` and the guard (which then refuses every tool call), and without
`/etc/factoryctl/factoryctl.toml` `run` refuses to start and the root step refuses every request.
**The managed settings, the unit templates and the baseline's format (3) do not change:** the package
test (`upgrade_from_0_2_2`, `units_unchanged`, `settings_unchanged`, [above](#ci-on-every-pull-request))
upgrades a 0.2.2 server whose units and managed settings 0.2.2's own `init` wrote, converts its
config, and 0.3.0's `init units` and `init settings` find both unchanged. So there is **no `init
settings` and no `accept config`**, and `init units` only in the one case of step 4. The release's
changelog entry (`/usr/share/doc/factoryctl/changelog.Debian.gz`) repeats these steps. Upgrade
between areas if you can ([below](#a-build-under-way)). With **no build running**, in this order:

1. **No build running** ([stop every build](#upgrading-stop-every-build-first)); the `preinst`
   refuses the upgrade while a `run`, a `session` or an active session unit is found.
2. `sudo apt update && sudo apt install factoryctl`. `claude-code` stays held at `2.1.330-1`:
   0.3.0 tests the same single version.
3. **Convert the config**, as [Converting a format 2 config](05-configuration.md#converting-a-format-2-config)
   says, with one config before and after: each deploy key moves to its repository (`[build]
   deploy_key`, each `[content_repositories]` entry a table), `[home] deploy_keys` and `credentials`
   go, the new settings are added (`stop_on_base_change`, `issues_by`, `plans_by`, with `plans_by =
   "owner"` also `stop_on_plan_change` and `[areas.plans]`, `skills_refused`,
   `stop_on_skill_choice`), and `format = 3`. 0.3.0's refusal of the old config names every one of
   these (`sudo factoryctl doctor <build>` prints it). Then `sudo factoryctl init config file
   <build> <file>`, which shows the difference and asks.
4. **The units, only if the credentials were in another order.** The credentials now load in a fixed
   order: `claude-token`, `gh-token`, `signing-key`, the build's alias, then the content
   repositories' by name. If the old `[home] credentials` listed them otherwise, `sudo factoryctl
   init units <build>` shows the session unit's `LoadCredential=` lines moving and asks; then `sudo
   systemctl daemon-reload`. Otherwise it says both units are unchanged, and nothing is needed.
5. **factoryctl's own settings and its journal** (#94; setup's step 12): `sudo factoryctl init tool`
   at a terminal ([04](04-commands.md#factoryctl-init-tool)) asks for the session logs' limits, the
   journal's and `stop_on_write_failure`, then writes `/etc/factoryctl/factoryctl.toml` and
   `/etc/systemd/journald@factoryctl.conf`. Then, as it prints, `sudo systemctl daemon-reload` (which
   reads the package's new drop-in for the namespace's socket) and `sudo systemctl enable --now
   systemd-journald@factoryctl.socket`.
6. **On GitHub, as the owner** (setup's GitHub step for the build's repository prints both):
   - **the area branches' ruleset** (#96): a branch ruleset on `refs/heads/<area-branch>`
     (`[areas] branch` with `{area}` as `*`), enforcement active, blocking force pushes and nothing
     else (no deletion rule, so GitHub can delete a merged area's branch; no required pull request
     or checks, so sessions can push), with **no one** in its bypass list, not the repository admin
     role or the owner either (#117: a write deploy key counts as the admin role). `doctor`'s `area branches` row checks it for each area still to build; the driver's
     token sees a ruleset's bypass list only when it is an admin's, so where it cannot, the row warns
     (`!`) and the owner checks the list by hand in the repository's settings. `run` does not
     refuse to start without it. The same bypass rule now applies to the tag ruleset: any bypass actor
     fails `tag ruleset`, and a list the token cannot see warns. **Empty the bypass list of an
     existing tag ruleset** that names the admin role or the owner (#117);
   - **squash merging** (#100): `gh api -X PATCH repos/<owner>/<repo> -F allow_squash_merge=true`,
     and squash kept among the allowed merge methods of any ruleset on the integration branch
     (`doctor`'s `squash merges` row). The gate merges with a squash a pull request whose own
     commits change and put back a protected path, whatever `merge_method` says, and stops
     (`merge_refused`) when GitHub refuses.

   An environment's deployment rules may now also be a tag pattern, or the integration branch with
   the owner as the only required reviewer (#68): a rule that passed before still passes.
7. **The runbook.** With `plans_by = "owner"` every session owes a receipt, with or without the
   owner's comments, and the prompt says so; a runbook written from 0.2.x's skeleton says to post
   one only when the owner has commented ("never post one otherwise"), and the runbook ranks above
   the prompt, so obedient sessions would end each run as `no_receipt`. Change that rule to post the
   receipt line the prompt gives at the end of every session (`factoryctl runbook <build>` prints
   it, [04](04-commands.md#factoryctl-runbook-build)), on the base branch, before the first run. With
   `plans_by = "session"` nothing changes. Any runbook: the guard now allows `gh` only from a list
   ([06](06-safety.md#4-the-guard-factoryctl-guard-a-claude-code-hook)), so a step that asks a
   session to close an issue or a pull request, remove a label, change a pull request's base, or
   run `gh` behind another word (`timeout 60 gh …`, `GH_PAGER=cat gh …`) must be rewritten
   (drop the wrapper; `--jq` or `| cat` instead of `GH_PAGER=cat`).
8. **`sudo factoryctl doctor <build>`**: every row passes. The new rows are `tool config`, `journal
   socket`, `journal settings`, `journal entry` (a warning only), `logs` (the space the logs use),
   `area branches`, `squash merges`, `base changes`, and `plans` and `area issues` (each only when
   its setting asks); `tamper` shows a checkout only behind as a `!`. Where GitHub refuses the
   driver token, `workflow permissions` and `interaction limits` may still warn (`!`), and `area
   branches` and `tag ruleset` when the bypass list cannot be seen: check those as the owner.

Then start the build.

#### A build under way

- **Upgrade between areas.** An area that already had sessions before the upgrade has no record of
  where it started: `sessions.toml` marks it `unrecorded`, and its next session is checked without
  that bound, **once** (bounding it would stop every area caught mid-way by an upgrade as
  `tamper`); that session records the integration branch's newest commit, read before its update,
  which bounds every later one ([06](06-safety.md#6-the-tamper-check-before-every-session)). If its
  worktree was already behind (the owner merged into the integration branch during the area), the
  session after that stops (`tamper`) until the area branch is rebased onto the integration branch,
  or deleted with its worktree.
- **Switching a build in progress** to `plans_by = "owner"` or `issues_by = "owner"` changes what
  the area in progress meets (a stop, or a session told that its plan may have changed):
  [03](03-build-model.md#approved-plans-and-the-owners-issues) says what to do.
- **No manual fast-forward of the checkout:** the update before each session does it, and a
  checkout only behind the base branch is not tampering
  ([03](03-build-model.md#a-protected-change-on-the-base-branch)).

#### What changes, nothing to do

- **`status`** gives each area's tokens and cost across runs, and `run_ended` the run's: Claude
  Code's own estimate at list prices (nothing is billed by it under a subscription), advisory, a
  session without figures counted as unknown, never as zero ([04](04-commands.md#tokens-and-cost)).
- **The log** (`log show|follow`, `watch text`): the accepted-baseline line names at most 20
  entries, an added or removed folder as one (`~/.claude/plugins (added, 412 paths)`), then `and N
  more`; `session_ended` ends with the session's tokens and cost; `area_built` adds a line for each
  submodule pin the merge moved, with GitHub's compare link; and new lines: `merged_squashed` (the
  commits a squash kept out), `logs_removed`, `journal_missed`, `checkout_updated`, and with
  approved plans `plan_changed`, `plan_accepted` and `base_changed`
  ([04](04-commands.md#factoryctl-events-build)).
- **Stop reasons.** New: `submodule_pin`, `link_out` and `commit_list_short` (the gate's last
  checks), `merged_elsewhere` (a merge that went into another branch than the integration branch),
  `journal` (with `stop_on_write_failure = true`), `issue_missing`, `plan_missing`,
  `plan_mismatch`, `plan_changed`, `base_changed` and `request_too_long` (which replaces
  `rulings_too_long`). Wider: `tamper` (also a checkout still behind after two updates that said they
  worked), `merge_refused` (also a squash GitHub refused). The root step's new refusals are
  `tool_config` and `journal`; `run` checks `tool config` before it starts.
- **The guard refuses more**: an unreadable `git`, `gh` or `factoryctl` subcommand (#88), every `gh`
  command outside the list (#97), more ways of writing a file, a `Skill` of `[guard]
  skills_refused`, and the `LSP` tool's operations outside its read list; each refusal names the
  rule ([06](06-safety.md#4-the-guard-factoryctl-guard-a-claude-code-hook)).
- **Old session logs are deleted** by `[logs]`, at the start of a run, after each merge and at its
  end, never an unbuilt listed area's nor `driver.log` ([04](04-commands.md#old-session-logs)).
- **Each request to the session service takes about half a second more**: the root step writes its
  decision to the journal, has it saved and reads it back (517 to 537 ms in the container test,
  systemd 259.9; ruling R34; to measure on the server), against the 5 seconds it allows. A
  connection that sends no request line now also waits up to 1 second for it.

### Upgrading from 0.3.0 to 0.4.0

**Decided (owner, 2026-12-22, 0.4.0).** The package test's `upgrade_from_0_3_0` checks the steps
below that it can. The config's format stays 3 and the tool's 1, but a build's config now needs
`[sessions] claude_version`, and the sessions need an effort level from the build's config or the
tool's. Steps 3 and 4 and step 5's `init settings` are enforced, never unguarded: until they are
done, a config without `claude_version` does not load, so `run`, `doctor`, `setup` and the session
service refuse it and its guard refuses every call; without the effort level `run`, `doctor` and the
session service refuse; without the unpacked program `run` and the driver stop (`claude_version`);
and 0.3.0's managed hook names no build, so the root step refuses every session and `run` and
`doctor` refuse it. Step 5's `init units` is not enforced: a unit left as 0.3.0 wrote it is caught
only by `doctor`'s `units` row, and by the wrapper's version check, which lets a session run the
package's `/usr/bin/claude` when that reports the build's version. Steps 1, 2, 6 and 7 are not
refused: without step 1 `doctor`'s `environments` row warns (`!`), without step 2 its `journal
socket` row fails (`✗`), and steps 6 and 7 are not checked, so do them before the first run. With
**no build running** ([stop every build](#upgrading-stop-every-build-first)), after `sudo apt update
&& sudo apt install factoryctl`, in this order, for every installed build:

1. **The driver token gets Environments: read** (#124), between runs, in the token's settings on
   GitHub (fine-grained, the build's repositories only; read-only, and neither token may write it,
   [07](07-build-server.md#the-two-tokens-permissions)). Listing an environment's secrets needs it;
   without it `doctor`'s `environments` row warns (`!`) for each environment with secrets and the
   owner checks them by hand. An organisation that approves tokens may ask for the changed token to
   be approved again (*to verify*).
2. **The journal namespace's varlink socket** (#130): the package installs a second drop-in,
   `/usr/lib/systemd/system/systemd-journald-varlink@factoryctl.socket.d/factoryctl.conf`
   (`SocketMode=0600`). Run `sudo systemctl daemon-reload`, then `sudo systemctl restart
   systemd-journald-varlink@factoryctl.socket`. The package's `postinst` runs neither. The restart
   also restarts the namespace's journald. Restarting only `systemd-journald@factoryctl.service` is
   not enough: the socket stays `0666` (seen in a container on systemd 259.9; the container suite's
   J7 makes the socket `0666` and checks these two steps make it `0600`). Until then `doctor`'s
   `journal socket` row fails.
3. **The effort level** (#123): set `[sessions] effort` (`"low"`, `"medium"`, `"high"`, `"xhigh"`
   or `"max"`) in the build's config, or in `/etc/factoryctl/factoryctl.toml` for every build of
   the server (`sudo factoryctl init tool` asks for it, or add the `[sessions]` table by hand); the
   build's wins ([05](05-configuration.md#sessions)). **Remove any `--effort` from `claude_args`**:
   0.4.0 refuses it there, in either spelling, and refuses the config. With no level, `run` and
   `doctor` refuse, naming both keys, and the session service refuses every session. A build's
   config is changed with `sudo factoryctl init config file <build> <file>`. An `[areas] branch`
   holding `/` is refused too (#121: it names the area's worktree folder).
4. **The build's Claude Code version** (#86, choices 4 to 7): add `claude_version` to the build's
   `[sessions]`, a version `factoryctl version` lists (`claude_version = "2.1.330"`; there is no
   default, [05](05-configuration.md#sessions)), with `sudo factoryctl init config file <build>
   <file>`. Without it the config is refused by name, pointing here. Then unpack that version under
   `/opt/factoryctl/claude/`: `factoryctl setup <build>` prints the commands in its step 7, one
   block per version, naming the builds that use it, so two builds on one version unpack it once
   ([07](07-build-server.md#claude-code)). The package's `/usr/bin/claude` stays, and must be there:
   each build's unit binds its own version over it. Remove any `/usr/local/bin/claude` (0.1.0's
   step): `doctor`'s `tools` row now fails on it. Until the program is unpacked, `run`, the driver
   and `doctor` stop with `claude_version`, naming `factoryctl setup <build>`.
5. **Each build's managed settings and units** (#80, #86), before its first session: `sudo
   factoryctl init settings <build>` writes the managed hook naming the build, `/usr/bin/factoryctl
   guard <build>`, in place of 0.3.0's (the root step, `run` and `doctor` refuse a hook naming no
   build); `sudo factoryctl init units <build>`, then `sudo systemctl daemon-reload`, writes the
   session unit with its new line, `BindReadOnlyPaths=/opt/factoryctl/claude/<version>/usr/bin/claude:/usr/bin/claude`.
   Each shows the difference and asks. Until `init units`, `doctor`'s `units` row fails, and a
   session runs the package's `/usr/bin/claude`, only if it reports the build's version (the
   wrapper refuses it otherwise).
6. **Each build's runbook** (#121): the update before every session now makes the area's worktree,
   and the session starts in it. A runbook from 0.3.0's skeleton has a step "Make the worktree"
   (`git worktree add --no-track -b …`): remove it, and say instead that the session starts in the
   area's worktree, `<worktrees>/<area branch>`, and works only inside it (`factoryctl runbook
   <build>` prints the new skeleton, [04](04-commands.md#factoryctl-runbook-build)). The runbook is
   on the base branch, so the owner commits the change there before the first run. A session that
   still runs the old step finds the worktree there and its `git worktree add` fails; the prompt
   tells it the step is already done.
7. **The session template's trust** (#121): sessions start in `<worktrees>/<area branch>`, not in
   the checkout, and **need no trust entry there**: the server test (fctest area 21, 2026-12-27,
   Claude Code 2.1.330) ran a `-p` session in a worktree that no entry trusted, and it worked as
   usual. Nothing to do; a `projects.<worktrees>.hasTrustDialogAccepted` entry, if added, is allowed
   and harmless.
8. **`sudo factoryctl doctor <build>`**: every row passes. New: `workflow writes` (#131; advisory,
   `run` does not check it); `journal socket` now covers the varlink socket; `config` names the
   effort level; `environments` warns where the token lacks Environments: read; `stop file` shows a
   stop naming an area as a `!`; `builds` (replacing `one build`: the installed builds, a `!` while
   this build has an area in progress), `builds apart` and `server lock` (#80, #85); `claude
   version` reads the build's own program; `tools` fails on a missing `/usr/bin/claude` or any
   `/usr/local/bin/claude`.

**A build under way.** A worktree made by a 0.3.0 session is of the same shape as the update's
(`git worktree add`, an absolute `gitdir:` line), so the update finds it and leaves it, or
fast-forwards it to the integration branch when it is on its branch, clean, with no commit the
integration branch lacks and its branch not on GitHub (*to verify* on the
server: a worktree made under 0.3.0 found and used). A worktree the update cannot use stops the run
(`worktree`) before the session is counted.

**A second build** (#80, #85): once the first build runs on 0.4.0, another may be installed
beside it, with its own pair of accounts, folders, repositories and tokens
([07](07-build-server.md#accounts)); `init config` refuses one that clashes. One build runs at a
time: a second `run` is refused, naming the build that holds the server lock, until it ends.

**Changing a build's Claude Code version later** (choice 6): edit `[sessions] claude_version`,
unpack the new version (`factoryctl setup <build>`), then `sudo factoryctl init units <build>` and
`sudo systemctl daemon-reload`, **between runs, before the next `run`**, best between areas. A unit
left for the old version is found by `doctor`'s `units` row; found only at the next session, by the
wrapper's version check, it costs a counted failed session rather than a clean stop. Each
`session_started` names the version, so the logs show where it changed.

**Going back to 0.3.0** refuses what 0.4.0 added: 0.3.0 refuses `[sessions] effort` and
`[sessions] claude_version` in the build's config and the `[sessions]` table in `factoryctl.toml`
as unknown keys, a managed hook naming the build (0.3.0's root step wants `/usr/bin/factoryctl
guard` alone, so `init settings` again), a stop file holding `session after <area>` or `area after
<area>` as one it cannot read, and any second config in `/etc/factoryctl/builds`. Remove them first
(`stop clear <build>` for the stop), and put `--effort` back in `claude_args` if it is wanted.

#### What changes, nothing to do

- **Stops at a named area** (#114): `stop session|area <build> --after <area>`; the stop file may
  hold `area after <area>`, `run_ended` gains `after`, the new event `stop_cleared` is notified,
  and `status --json` and `list --json` give `stop_after` ([04](04-commands.md#factoryctl-stop-mode-build)).
- **The gate** also stops (`needs_decision`) when the area's issue is labelled `needs-decision`, as
  read with its comments, not only its pull request.
- **The look** reads the area issues once per pass, and no longer reads again the merged pull
  request of an area it found built earlier in the run (#128): a built area whose merged pull
  request is gone is noticed by the next run.
- **New stop reason** `worktree` (#121): the update could not make or refresh the area's worktree,
  or it is not there after the update.
- **`session_started`** names the effort level and where it came from; the session's log holds the
  same words, the session service's line before Claude Code's own. Since plan 3 it also names the
  build's Claude Code version (`claude_version`, #86), and the session's log starts with what the
  update before it said about the area's worktree.
- **Several builds installed** (#80, #85): `/etc/factoryctl/builds` may hold several configs, kept
  apart; the stop reason `builds_clash` replaces `several_builds` (which older logs still show): a
  config of another build that cannot be read or clashes, or another build holding the server lock
  when the root step looks. The guard reads only its own build's config.
- **The server lock** (#80): the package's `tmpfiles.d` now makes `/run/factoryctl-drivers` and
  `server.lock` in it at every boot and every `systemd-tmpfiles --create` (the package's `postinst`
  runs it). `list` ends with the build running on the server and lists a config it cannot read as
  a row of its own; `status` names another build running; both carry `server_lock_held_by` in
  JSON. `info <build>` names the build's Claude Code version and its program.

### Upgrading from 0.4.0 to 0.5.0

The config's format stays 3 and the tool's 1, and the tested Claude Code version is unchanged
(2.1.330). **No config, unit, settings or template change is needed.** With **no build running**
([stop every build](#upgrading-stop-every-build-first)):

1. `sudo apt update && sudo apt install factoryctl`. apt brings two new dependencies, `acl` (`init
   checkouts` sets ACLs) and `curl` (`stage config` and `init checkouts` read GitHub's host keys).
2. `sudo factoryctl doctor <build>`, for every installed build: every row passes. The `template`
   row now reads the template's files, as the root step does at each session; a file the driver
   user cannot read fails it. An existing template whose `.gitconfig` still holds `<name>`,
   `<email>` or `<signing key>` fails the row and the root step. The row's message names the fix:
   `factoryctl stage config <build>`, edit the staged copy, then `factoryctl accept config
   <build>`.

The package test checks that the server's files come through unchanged (`upgrade_from_0_4_0`), that
`acl` and `curl` are installed (`acl_curl_after_upgrade`), and that `init settings` and `init units`
find nothing to write (`units_and_settings_unchanged`).

**An existing template is untouched.** Only a new build's `stage config`, one with no template yet,
seeds the files ([04](04-commands.md), #144); a build that has one gets it copied as before. An
installed build's checkouts are left as they are: `init checkouts` (#143) is for installing a build.
A checkout that is moved away and cloned again takes its worktrees' git dirs with it: move the
worktrees folder's worktrees away too. `init checkouts`, `run` and `doctor`'s `checkout` row name
any that are left (#153).

#### What changes, nothing to do

- **The gate** (#83) finds a pull request's changed files by comparing the trees of its head and
  its merge base, with no limit of 3,000 files: a larger pull request, which 0.4.0 left to the
  owner (`short_file_list`, no longer written), can now merge when every rule holds. A tree GitHub
  cuts short stops as `commit_list_short`.
- **`init units` and `init tool`** (#145) reload systemd after writing a unit or drop-in.
- **`setup`** (#143, #144, #146) prints shorter steps, and the rulesets as `gh api` commands for
  the owner to run ([installing a build](#installing-a-build)).
