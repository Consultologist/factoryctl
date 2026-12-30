# factoryctl

Commandline tool to control VPS software factory: unattended Claude Code builds on a GitHub
repository, merged by a gate only when it is safe.

## Install

On Ubuntu or Debian, from the apt repository at `packages.consultologist.ai`. `factoryctl setup`
prints these steps first, with GitHub's own apt repository for `gh`, which the package depends on:

```bash
sudo mkdir -p -m 755 /etc/apt/keyrings
curl -fsSL https://packages.consultologist.ai/key.gpg | sudo tee /etc/apt/keyrings/consultologist.gpg >/dev/null
echo "deb [signed-by=/etc/apt/keyrings/consultologist.gpg] https://packages.consultologist.ai stable main" | sudo tee /etc/apt/sources.list.d/consultologist.list
sudo apt update && sudo apt install factoryctl
```

The full steps, with `gh`'s repository, are in [docs/08-distribution.md](docs/08-distribution.md).

## Upgrade

Stop every build first: the package refuses to upgrade while one runs. Each release's own steps are
in [docs/08-distribution.md](docs/08-distribution.md), "Upgrading from …", and in its changelog
(`/usr/share/doc/factoryctl/changelog.Debian.gz`). **0.3.0 changes the config's format:** a
`format = 2` config is converted by hand, and `sudo factoryctl init tool` writes factoryctl's own
settings before any build runs again ([Upgrading from 0.2.2 to
0.3.0](docs/08-distribution.md#upgrading-from-022-to-030)). **0.4.0 lets
several builds be installed, one running at a time, each with its own users and its own Claude Code
version:** every build's config gains `[sessions] claude_version`, that version is unpacked under
`/opt/factoryctl/claude/` (`factoryctl setup <build>` prints how), and `sudo factoryctl init
settings <build>` and `init units <build>` run again before its first session ([Upgrading from 0.3.0
to 0.4.0](docs/08-distribution.md#upgrading-from-030-to-040)). **0.5.0 changes no config, unit,
settings or template:** upgrade, then run `sudo factoryctl doctor <build>` for every build
([Upgrading from 0.4.0 to 0.5.0](docs/08-distribution.md#upgrading-from-040-to-050)).

## Licence

`AGPL-3.0-or-later`: see `LICENSE`.
