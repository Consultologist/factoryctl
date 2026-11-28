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

## Licence

`AGPL-3.0-or-later`: see `LICENSE`.
