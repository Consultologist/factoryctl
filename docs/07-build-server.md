# 07 The build server

The reference setup, as built and tested for the M39 build (an Ubuntu 26.04 VPS). `factoryctl setup`
prints these steps with a build's values filled in; `factoryctl doctor` checks the ones it can.
Placeholders: `<admin>` (M39: `ubuntu`), `<builder>` (M39: `factoryctl`), `<host>`, `<port>`.

## Accounts

| Account | Purpose | Rights |
|---|---|---|
| `<admin>` | you, administering the server | sudo **with a password**; SSH with key + password + TOTP |
| `<builder>` | runs the builds | **no sudo, no password**; no SSH from outside; lingering |

```bash
sudo adduser --disabled-password --gecos "" <builder>
sudo usermod -p '!*' <builder>              # no password can ever match
sudo loginctl enable-linger <builder>       # its services run without a login, survive logouts
```

- Remove any `NOPASSWD` sudo rule for `<admin>` (cloud images ship one, in
  `/etc/sudoers.d/90-cloud-init-users`), and check with `visudo -c`.
- Optional: disable cloud-init after first boot (`/etc/cloud/cloud-init.disabled`) once the network
  config it wrote is confirmed to stand alone.
- Unattended upgrades on, **automatic reboot off**: a reboot stops a running build (the driver
  does not restart itself; `factoryctl run` resumes from what was pushed).

**Getting a shell as `<builder>`:** `machinectl shell <builder>@` as `<admin>`, without `sudo`
(polkit asks for `<admin>`'s password). The package is `systemd-container`.

## SSH

| Who | From | Needs |
|---|---|---|
| `<admin>` | anywhere | key, then password, then TOTP code |
| `<builder>` | `localhost` only | its own key, listed in a **root-owned** file |

`/etc/ssh/sshd_config.d/` (sshd keeps the **first** value it reads, so prefixes matter):

```
# 04-builder-local.conf  (must sort before 05)
Match User <builder> Address 127.0.0.1,::1
    AuthorizedKeysFile /etc/ssh/authorized_keys/%u
    AuthenticationMethods publickey
    KbdInteractiveAuthentication no
    PasswordAuthentication no
    AllowTcpForwarding no
    X11Forwarding no

# 05-mfa.conf
UsePAM yes
KbdInteractiveAuthentication yes
AuthenticationMethods publickey,keyboard-interactive

# 10-allow-users.conf
AllowUsers <admin> <builder>@127.0.0.1 <builder>@::1
```

- **TOTP:** `libpam-oath` with a root-owned `/etc/users.oath`; in `/etc/pam.d/sshd`, after
  `@include common-auth`: `auth required pam_oath.so usersfile=/etc/users.oath window=2 digits=6`.
  Keep the Base32 secret in a password manager: it is the recovery.
- **The root-owned key file** means nothing running as `<builder>` (an agent) can add a key and
  open a way in.
- Check with `sudo sshd -T -C user=<builder>,addr=127.0.0.1,host=localhost`; test from a new
  terminal before closing the old session.

**From the laptop:** `<builder>` is reached by jumping through `<admin>`:

```
Host <host-alias>
  HostName <host>
  Port <port>
  User <admin>
  IdentityFile ~/.ssh/<admin-key>
  ControlMaster auto
  ControlPath ~/.ssh/cm-%r@%h:%p
  ControlPersist 4h

Host <host-alias>-build
  HostName 127.0.0.1
  Port <port>
  User <builder>
  ProxyJump <host-alias>
  IdentityFile ~/.ssh/<builder-key>
  IdentitiesOnly yes
  HostKeyAlias [<host>]:<port>
  AddKeysToAgent 4h
  ControlMaster auto
  ControlPath ~/.ssh/cm-%r@%h:%p
  ControlPersist 4h
```

One `ssh <host-alias>-build true` asks for the password, the code and the key's passphrase, and
then everything (terminals, herdr) reuses the connection for four hours. **Gotcha:** some
terminals (Warp) define their own `ssh` shell function; use `command ssh` in aliases.

## A terminal that survives disconnects

The M39 build ran in **herdr**, whose server (`herdr-core serve`) runs as `<builder>` under
lingering, started at boot by a user service. Laptop clients attach through the jump above; a
client disconnecting (sleep, timeout) leaves the server, its panes and the build running. Any
multiplexer run as `<builder>` under lingering works the same way (tmux, for instance). Check that
the server's cgroup is under `user@<uid>.service`, not a `session-N.scope`.

## GitHub access

| What | How | Why |
|---|---|---|
| **Git over SSH, one deploy key per repository** | `~/.ssh/deploy_<repo>`, registered on that repository with write access; an SSH host alias `github-<repo>` per key | a leaked key reaches one repository |
| **URL rewriting** | `git config --global url."git@github-<repo>:<org>/<repo>".insteadOf` for the `https://`, `git@` and `ssh://` forms | submodules (whose `.gitmodules` use https) fetch and push through the right key |
| **GitHub's host keys** | taken from `https://api.github.com/meta` into `known_hosts` | not trusted on first use |
| **`gh` with a fine-grained token** | the organisation's repositories; Contents, Issues, Pull requests: read and write; Metadata and Checks: read; plus whatever reading the branch rules needs (**to verify**: `doctor` checks that it can read them) | issues, PRs, labels, merges, checks |
| **`gh` uses SSH for git** | `gh config set git_protocol ssh` | git operations go through the deploy keys, never the token |

The M39 clone script (`clone-consultologist-repos.sh`) did the keys, aliases, rewriting and cloning
for ten repositories, and printed the REST calls that register each key. `factoryctl setup` prints the
same steps; the script is the reference until then.

## Signing

`<builder>` signs every commit with a GPG key of its own (AI attribution in commit messages is
allowed for this key only, by the owner's choice). `git config --global commit.gpgsign true` and
`user.signingkey`. The key's public half is added to the owner's GitHub account. **Note the key's
expiry date**: an expired key stops every commit, and so the build.

## Claude Code

- **Logged in with the subscription** (`claude auth status`: `authMethod: claude.ai`).
  `claude -p` draws from the same plan limits as interactive use.
- **No `ANTHROPIC_API_KEY`** in `<builder>`'s environment: in `-p` mode it always takes precedence
  and moves billing to the API.
- **The model** is set in `<builder>`'s `~/.claude/settings.json` (`/model`), the only settings file
  sessions read besides the build's own.
- **Plugins:** the runbook's skills must be installed and enabled (M39: superpowers).
- **Trust:** open `claude` once in the checkout and accept the trust prompt.
- **Usage limits:** a session that hits a limit ends (it does not wait, unlike interactive mode).
  factoryctl waits `wait_minutes` and retries; `wait_minutes = 60` lets `max_sessions` span more than
  one five-hour window.

## Notifications

Optional: an ntfy topic (`[notify] ntfy_topic`), subscribed to on a phone, for stops, blocks and
merges.

## Known limits of the M39 server

- The Web E2E suite (Playwright) does not run there: no browser is installed and nothing serves the
  app during `dotnet test`. CI runs it, and the gate requires CI to be green. The runbook could
  filter E2E out of the local verify step to reduce noise in the PR bodies.
