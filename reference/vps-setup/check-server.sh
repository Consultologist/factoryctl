#!/usr/bin/env bash
# Check that the build server is set up as docs/ describes. Read-only: it changes nothing.
#
#   As the admin (system checks; uses sudo, so it asks for the password):
#     AGENT=<agent> ./check-server.sh --admin
#   As the build account (its own setup):
#     MAIN_REPO=<main-repo> ./check-server.sh
#
# Example values (example.toml): AGENT=factory, MAIN_REPO=Consultologist-Blazor.
# Prints one line per check: PASS, FAIL (something to fix) or WARN (worth a look). Exits 1 if any FAIL.
set -uo pipefail

fails=0
pass() { printf '  PASS  %s\n' "$*"; }
fail() { printf '  FAIL  %s\n' "$*"; fails=$((fails + 1)); }
warn() { printf '  WARN  %s\n' "$*"; }
check() { local what=$1; shift; if "$@" >/dev/null 2>&1; then pass "$what"; else fail "$what"; fi; }

admin_checks() {
  local agent="${AGENT:?set AGENT to the build account (example: factory)}"
  echo "== System (as $(id -un))"
  check "sudo works for this account (asks for the password)" sudo -v
  if sudo -n -l -U "$agent" 2>/dev/null | grep -q "may run"; then fail "$agent can use sudo"; else pass "$agent has no sudo"; fi
  [[ "$(sudo getent shadow "$agent" | cut -d: -f2)" == '!*' ]] && pass "$agent has no password ('!*')" || fail "$agent's password field is not '!*'"
  check "$agent lingers" test -e "/var/lib/systemd/linger/$agent"
  [[ "$(ls /var/lib/systemd/linger/ 2>/dev/null | tr '\n' ' ')" == "$agent " ]] && pass "only $agent lingers" || warn "lingering: $(ls /var/lib/systemd/linger/ | tr '\n' ' ')"
  if sudo test -e /etc/sudoers.d/90-cloud-init-users; then fail "90-cloud-init-users (NOPASSWD) is back"; else pass "no NOPASSWD rule from cloud-init"; fi
  check "visudo -c parses" sudo visudo -c
  [[ "$(cloud-init status 2>/dev/null | awk '{print $2}')" == disabled ]] && pass "cloud-init disabled" || warn "cloud-init: $(cloud-init status 2>/dev/null)"
  [[ "$(timedatectl show -p NTPSynchronized --value 2>/dev/null)" == yes ]] && pass "clock synchronised (TOTP)" || fail "clock not synchronised (TOTP codes will fail)"
  check "unattended-upgrades enabled" systemctl is-enabled unattended-upgrades
  if apt-config dump 2>/dev/null | grep -qi 'Automatic-Reboot "true"'; then fail "unattended upgrades may reboot (stops a build)"; else pass "no automatic reboot"; fi
  [[ -f /var/run/reboot-required ]] && warn "a reboot is pending (stop the build first)" || pass "no reboot pending"

  echo "== SSH"
  check "sshd config is valid" sudo sshd -t
  local t; t=$(sudo sshd -T 2>/dev/null)
  grep -qi '^authenticationmethods publickey,keyboard-interactive' <<<"$t" && pass "key + password + TOTP for everyone" || fail "AuthenticationMethods is not publickey,keyboard-interactive"
  grep -qi "^allowusers .*$agent@127.0.0.1" <<<"$t" && pass "$agent allowed from localhost only" || fail "AllowUsers does not limit $agent to localhost"
  local l; l=$(sudo sshd -T -C "user=$agent,addr=127.0.0.1,host=localhost" 2>/dev/null)
  grep -qi '^authorizedkeysfile /etc/ssh/authorized_keys/%u' <<<"$l" && pass "$agent's keys come from the root-owned file" || fail "$agent's AuthorizedKeysFile is not /etc/ssh/authorized_keys/%u"
  [[ "$(stat -c %U "/etc/ssh/authorized_keys/$agent" 2>/dev/null)" == root ]] && pass "/etc/ssh/authorized_keys/$agent is root-owned" || fail "/etc/ssh/authorized_keys/$agent missing or not root-owned"
  sudo grep -q '^auth required pam_oath.so' /etc/pam.d/sshd && pass "PAM asks for the TOTP code" || fail "pam_oath line missing in /etc/pam.d/sshd"
  [[ "$(sudo stat -c '%U %a' /etc/users.oath 2>/dev/null)" == "root 600" ]] && pass "/etc/users.oath is root 600" || fail "/etc/users.oath missing or not root 600"

  echo "== herdr"
  local pid; pid=$(pgrep -u "$agent" -o herdr-core || true)
  if [[ -z "$pid" ]]; then fail "herdr's server is not running as $agent"
  elif grep -q 'user@.*\.service' "/proc/$pid/cgroup"; then pass "herdr's server runs under $agent's user manager (survives logouts)"
  else fail "herdr's server lives in a login session (dies with it)"; fi
  pgrep -u "$(id -un)" herdr >/dev/null && warn "herdr runs as $(id -un) too" || pass "no herdr as $(id -un)"

  echo "== Firewall"
  if command -v ufw >/dev/null && sudo ufw status | grep -q 'Status: active'; then pass "ufw active"; else warn "no host firewall active (docs/08-maintenance.md#firewall)"; fi
}

agent_checks() {
  local repo="${MAIN_REPO:?set MAIN_REPO to the main repository (example: Consultologist-Blazor)}"
  echo "== Account ($(id -un))"
  if sudo -n true 2>/dev/null; then fail "this account can use sudo"; else pass "no sudo"; fi
  [[ "$(stat -c %a ~/.gnupg 2>/dev/null)" == 700 ]] && pass "~/.gnupg is 700" || warn "~/.gnupg is not 700"
  [[ -e ~/.bash_profile ]] && warn "~/.bash_profile exists (bash then skips ~/.profile)" || pass "no ~/.bash_profile"

  echo "== GitHub"
  local a; a=$(ssh -T -o BatchMode=yes "git@github-$repo" 2>&1 || true)
  [[ "$a" == *"successfully authenticated"* ]] && pass "deploy key for $repo accepted" || fail "deploy key for $repo: $a"
  check "gh is logged in" gh auth status
  [[ "$(gh config get git_protocol 2>/dev/null)" == ssh ]] && pass "gh uses SSH for git" || fail "gh git_protocol is not ssh"
  local d; d=$(mktemp -d)
  if (cd "$d" && git init -q && git commit -q --allow-empty -m t && git log --show-signature -1 2>&1 | grep -q 'Good signature'); then
    pass "commits are signed (Good signature)"; else fail "signing a test commit failed"; fi
  rm -rf "$d"
  if echo t | gpg --batch --pinentry-mode error --clearsign >/dev/null 2>&1; then pass "signing needs no passphrase prompt"; else fail "signing needs a passphrase (unattended commits will fail)"; fi

  echo "== Claude Code"
  check "claude is installed" command -v claude
  claude auth status 2>/dev/null | grep -q '"authMethod": "claude.ai"' && pass "logged in with the subscription" || fail "not logged in with the subscription"
  [[ -z "${ANTHROPIC_API_KEY:-}" ]] && pass "no ANTHROPIC_API_KEY (billing stays on the plan)" || fail "ANTHROPIC_API_KEY is set (moves -p billing to the API)"

  echo "== Toolchain"
  check "dotnet is installed" command -v dotnet
  dotnet workload list 2>/dev/null | grep -q wasm-tools && pass "wasm-tools workload" || fail "wasm-tools workload missing"
  check "jq is installed" command -v jq
  command -v pwsh >/dev/null && pass "pwsh (optional)" || warn "pwsh not installed (optional)"
  ls -d ~/.cache/ms-playwright/chromium_headless_shell-* >/dev/null 2>&1 && pass "a Playwright browser is in place ($(ls -d ~/.cache/ms-playwright/chromium_headless_shell-* | sed 's/.*-//' | tr '\n' ' '))" || warn "no Playwright browser (docs/06-toolchain.md)"

  echo "== Builds"
  [[ -d "$HOME/Projects/$repo/.git" ]] && pass "$repo is cloned" || fail "$repo is not cloned in ~/Projects"
  ls ~/.config/factory-builds/*.conf >/dev/null 2>&1 && pass "build configs: $(ls ~/.config/factory-builds/*.conf | xargs -n1 basename | tr '\n' ' ')" || warn "no build config in ~/.config/factory-builds"
  ls ~/*.stop >/dev/null 2>&1 && warn "a stop file exists: $(ls ~/*.stop | tr '\n' ' ')" || pass "no stop file pending"
  df -P "$HOME" | awk 'NR==2 {gsub("%","",$5); if ($5 > 85) print "  WARN  disk "$5"% used"; else print "  PASS  disk "$5"% used"}'
}

case "${1:-}" in
  --admin) admin_checks ;;
  -h|--help) sed -n '2,/^set /p' "$0" | sed '$d' | sed 's/^# \{0,1\}//'; exit 0 ;;
  "") agent_checks ;;
  *) echo "unknown option '$1' (try --help)" >&2; exit 2 ;;
esac

echo
(( fails == 0 )) && echo "All checks passed." || { echo "$fails check(s) failed."; exit 1; }
