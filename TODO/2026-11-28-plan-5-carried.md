# Carried from plan 5 (2026-11-28)

What plan 5 (the `.deb`, the releases and the apt repository) leaves for later. Plan 5 built the
man pages and completions (Task 1), the `.deb`'s files, group and folders (Task 2), CI's `package`
job (Task 3), the docs and `setup`'s first step (Task 4), the release workflow (Task 5) and, in
`Consultologist/packages`, the publish workflow (Task 6). The design is in
[08](../docs/08-distribution.md). When the `factoryctl` repository is on GitHub, each item becomes an
issue there and this file is deleted.

## The owner's steps to the first release

In order. The exact commands are in [08, *The owner's steps to the first release*](../docs/08-distribution.md#the-owners-steps-to-the-first-release)
(one source: do not copy them here).

- [ ] 1. Make the apt key: a passphrase-protected primary and a signing subkey.
- [ ] 2. Back up the primary (with its revocation certificate) on an encrypted, offline medium.
      The laptop's secrets are deleted only after step 5 has imported that backup and the backup
      is checked (docs/08's order).
- [ ] 3. Set Pages' source to GitHub Actions, with the domain `packages.consultologist.ai` (DNS and
      verification were done 2026-11-28). This creates the `github-pages` environment.
- [ ] 4. Restrict that environment to the `main` branch.
- [ ] 5. Import the backup into a throwaway home and export only the signing subkey, with no
      passphrase, as the `APT_SIGNING_KEY` secret of the `github-pages` environment in
      `Consultologist/packages`.
- [ ] 6. Merge both pull requests (factoryctl's and `packages`'). Do not run `publish` yet: it fails
      until a release exists.
- [ ] 7. Tag `v0.1.0` on `main` (signed), push it, and when the release exists run `publish`; then
      enforce HTTPS.
- [ ] 8. Install on the server (`setup`'s first step), then run server checks 1, 3, 4 and 5 of
      [the 4d note](2026-11-27-plan-4d-carried.md), check 1 first.

## Still to verify

- [x] The first real upgrade (0.1.0 to 0.2.0, the version 0.1.1 became). Done (2026-12-03): the
      package test's `upgrade_from_0_1_0` upgrades a 0.1.0 package (built from the `v0.1.0` tag)
      holding a build config, a credentials file, a baseline, a group member and a server-wide
      managed settings file, and all come through unchanged. The upgrade on the server is the
      owner's, after the release (docs/08, "Upgrading from 0.1.0 to 0.2.0").
- [x] That setting Pages' source creates the `github-pages` environment (step 3), as docs/08 expects.
      Done (2026-11-28): the environment exists, restricted to `main`; Pages builds from the
      workflow, with `packages.consultologist.ai` and HTTPS enforced.
- [x] The empty-passphrase subkey export (step 5): only the owner can do it, with the pinentry; the
      check is in docs/08. Done (2026-11-28): the first publish signed unattended with it.
- [ ] Whether apt on the server uses `gpgv` or `sqv` for the signature, seen at the first
      `apt update` (apt 3.2.1 depends on `gpgv`; to verify).
- [x] The first real publish signs with SHA-512. Done (2026-11-28): `gpg --list-packets Release.gpg`
      shows `digest algo 10`, and `gpg --verbose --verify InRelease` (with `key.gpg` imported) shows
      `digest algorithm SHA512` from the subkey. (`--list-packets` on the clearsigned `InRelease`
      does not reach its signature, so it cannot show the digest; docs/08 says so.)
- [x] The release and publish workflows' first real runs. Done (2026-11-28): the `v0.1.0` tag's
      release run published the `.deb`, the binary and `SHA256SUMS` (all three match); the first
      publish run deployed the site, whose `key.gpg`, signed `InRelease` and `Packages` (factoryctl
      0.1.0-1, matching the release's checksum) are served at `packages.consultologist.ai`.
- [x] CI's `package` job's first run. Done (2026-11-28): it passed on #37.

## Parked

- CI compiles `cargo-deb` on every run; a cache would speed it (Task 3).
- The publish workflow fails every day until factoryctl's first release, by design: there is
  nothing to publish, and the live site is kept (P15).
- A release signal from factoryctl to `packages`, instead of the daily run:
  [`TODO/v2/release-signal.md`](v2/release-signal.md).

## What the build found and decided that differs from the approved plan

- **The folders** (`/etc/factoryctl`, `/etc/factoryctl/builds`, `/var/lib/factoryctl`) are made by
  creation-only tmpfiles lines, **not shipped in the `.deb`** as owner decision 10 said: cargo-deb
  3.8.0 cannot ship empty directories (P7). They are not dpkg-owned (`dpkg -S` does not name them).
  The owner may choose a dpkg-owned placeholder file in each instead.
- **Depends** is `$auto, git, gh, openssh-client, procps, systemd, debconf (>= 0.5) | debconf-2.0`
  (P8, P5, P6, P10), not the brief's string. `docs/*.md` ship under
  `usr/share/doc/factoryctl/docs/` because of the README collision.
- **postrm's messages go to standard error** (P9): under debconf standard output is the frontend's
  pipe.
- **postrm uses `db_fset ... seen false`, not `db_reset`** (P11), and `db_purge` at the end of
  purge.
- **The apt key** is a passphrase-protected primary kept offline, with a signing subkey in CI (P12).
- **SHA-512** is set in the publish workflow's `conf/gpg.conf` (P13, P17); the digest check in the
  publish test only guards the output, since RSA 4096 already defaults to SHA-512 on Ubuntu 26.04.
- **A source with no release yet is skipped** with a log line (P15).
- **Only the newest release is published** (P16): older versions are installable only from GitHub
  releases.

## The controller's rulings P1 to P17 (made during the build, for the owner to review)

Each line ends with what it costs if wrong.

- **P1:** the completions example writes `factoryctl.bash`, `_factoryctl`, `factoryctl.fish`, and
  mangen `*.1`; Task 2's assets name them. A rename.
- **P2:** the build commands live once in `scripts/build-deb.sh`, called by CI and the release, so a
  release is built as CI builds it. One script to inline.
- **P3:** postrm's first running-build pattern (`pgrep -f '(^|/)factoryctl run '`); replaced by P5.
  A test row adjusts the pattern.
- **P4:** docs/08 holds the owner's steps in full; this note lists them briefly. None.
- **P5:** postrm keeps everything when any process named `factoryctl` exists, or when `pgrep` is
  missing or fails; `procps` is depended on. A purge-yes refused while a stray `factoryctl` (a
  `watch`) runs; the message says why.
- **P6:** a minimal `config` script loads the debconf templates; `debconf` is depended on. None.
- **P7:** folders by tmpfiles lines, not shipped (see above). The owner may prefer a placeholder
  file.
- **P8:** the depends list and the docs folder (see above). Two strings.
- **P9:** postrm's messages on standard error. None.
- **P10:** `systemd` is depended on (sysusers, tmpfiles). None on a server.
- **P11:** `db_fset`, not `db_reset`. A preseeded true deletes data on a noninteractive purge,
  explicitly.
- **P12:** offline primary, CI signing subkey, the secret set with `gh secret set` from a file
  deleted after; `key.gpg` exported by the publish workflow. A few more steps for the owner.
- **P13:** SHA-512 in the publish workflow's gpg.conf; Task 6's digest check guards the output
  (RSA 4096 already defaults to SHA-512 on Ubuntu 26.04, P17). SHA-256, which apt
  accepts.
- **P14:** `TODO/v2/release-signal.md` was written in Task 4 so docs/08's link resolves. None.
- **P15:** a source with no usable release is skipped; the run fails only when no source yields a
  package or on any listing, download or check error. A source silently absent until its first
  release (logged).
- **P16:** only each source's newest usable release is fetched and checked, and its `.deb`'s version
  must start with the tag's `X.Y.Z`. Older versions not installable from apt.
- **P17:** the three gpg.conf lines are in a tracked `conf/gpg.conf` used by the workflow and the
  test. None.

## For the post-merge CLAUDE.md pull request

- The "This repository is private until it is ready" line (Decided, in one place) says public now:
  the owner made `Consultologist/factoryctl` public on 2026-11-28. Also `reference/github-notes.md:41`.
- The status table and the plan 5 row (built, merged).

## Left in the 4d note

The 4d note's open items that plan 5 does not touch stay there:
[2026-11-27-plan-4d-carried.md](2026-11-27-plan-4d-carried.md) (the owner's decisions, the build
server's real-tool checks, the first real build, v2). Its server checks 1, 3, 4 and 5 are step 8
above.
