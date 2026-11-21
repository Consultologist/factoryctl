#!/usr/bin/env bash
# Clone every repo of a GitHub organisation on this machine, each over its own deploy key.
# Set ORG and REPOS below for your organisation; the values here are the example server's
# (see example.toml).
#
#   ./clone-consultologist-repos.sh                 # set up SSH + git, then clone or update
#   ./clone-consultologist-repos.sh --print-keys    # print the commands that register the
#                                                   # deploy keys (run them where gh is logged in)
#
# For each repo it:
#   1. writes a Host alias  github-<repo>  that uses ~/.ssh/deploy_<suffix> and nothing else;
#   2. adds global git url.<alias>.insteadOf rules for the repo's https:// and git@ URLs, so
#      submodules (whose .gitmodules use https) fetch AND push through the right key too;
#   3. checks the key is accepted, then clones with --recurse-submodules (or fetches and
#      updates submodules if the checkout already exists).
# Safe to run again: the SSH config block is replaced in place, the git rules are rewritten.
set -euo pipefail

ORG="Consultologist"
BASE="$HOME/Projects"

# repo name | key file suffix (~/.ssh/deploy_<suffix>) | checkout path | write access?
REPOS=(
  "Consultologist-Blazor|blazor|$BASE/Consultologist-Blazor|yes"
  "consultologist-workflows|workflows|$BASE/consultologist-workflows|yes"
  "consultologist-package-format|package-format|$BASE/consultologist-package-format|yes"
  "consultologist-provenance|provenance|$BASE/consultologist-provenance|yes"
  "consultologist-agents|agents|$BASE/consultologist-agents|yes"
  "consultologist-operations|operations|$BASE/consultologist-operations|yes"
  "consultologist-smart-panel|smart-panel|$BASE/consultologist-smart-panel|yes"
  "consultologist-copilot-agent|copilot-agent|$BASE/consultologist-copilot-agent|yes"
  "consultologist-zoom-app|zoom-app|$BASE/consultologist-zoom-app|yes"
  "Consultologist|Consultologist|$BASE/Consultologist|yes"
)

SSH_DIR="$HOME/.ssh"
SSH_CONFIG="$SSH_DIR/config"
BEGIN="# >>> consultologist deploy keys >>>"
END="# <<< consultologist deploy keys <<<"

alias_of() { echo "github-$1"; }

# --- --print-keys: emit REST calls that register each public key as a deploy key ---------
if [[ "${1:-}" == "--print-keys" ]]; then
  echo "# Run these where gh is logged in as a repo admin (e.g. your workstation)."
  for row in "${REPOS[@]}"; do
    IFS='|' read -r repo suffix _ write <<<"$row"
    pub="$SSH_DIR/deploy_${suffix}.pub"
    [[ -f "$pub" ]] || { echo "# MISSING $pub — skipped $repo" ; continue; }
    ro=$([[ "$write" == yes ]] && echo false || echo true)
    printf "gh api -X POST repos/%s/%s/keys -f title=%q -f key=%q -F read_only=%s --jq '.id'\n" \
      "$ORG" "$repo" "vps build ($(hostname))" "$(cut -d' ' -f1,2 "$pub")" "$ro"
  done
  exit 0
fi

mkdir -p "$SSH_DIR" && chmod 700 "$SSH_DIR"
touch "$SSH_CONFIG" && chmod 600 "$SSH_CONFIG"

# --- 1. GitHub's host keys, taken from its API over TLS rather than trusted on first use ---
KNOWN="$SSH_DIR/known_hosts"
touch "$KNOWN" && chmod 600 "$KNOWN"
curl -fsSL https://api.github.com/meta | python3 -I -c '
import json, sys
for k in json.load(sys.stdin)["ssh_keys"]:
    print("github.com " + k)' | while read -r line; do
  grep -qxF "$line" "$KNOWN" || echo "$line" >> "$KNOWN"
done

# --- 2. One Host alias per repo, in a block this script owns --------------------------------
block="$BEGIN"$'\n'
for row in "${REPOS[@]}"; do
  IFS='|' read -r repo suffix _ _ <<<"$row"
  block+="Host $(alias_of "$repo")
  HostName github.com
  User git
  IdentityFile $SSH_DIR/deploy_${suffix}
  IdentitiesOnly yes
"
done
block+="$END"
tmp=$(mktemp)
awk -v b="$BEGIN" -v e="$END" '$0==b{skip=1} !skip{print} $0==e{skip=0}' "$SSH_CONFIG" > "$tmp"
printf '%s\n' "$block" >> "$tmp"
mv "$tmp" "$SSH_CONFIG" && chmod 600 "$SSH_CONFIG"

# --- 3. URL rewrites: every spelling of the repo's URL goes through its alias ---------------
# git picks the LONGEST matching insteadOf, so .../Consultologist and .../Consultologist-Blazor
# do not collide.
for row in "${REPOS[@]}"; do
  IFS='|' read -r repo _ _ _ <<<"$row"
  key="url.git@$(alias_of "$repo"):$ORG/$repo.insteadOf"
  git config --global --unset-all "$key" 2>/dev/null || true
  git config --global --add "$key" "https://github.com/$ORG/$repo"
  git config --global --add "$key" "git@github.com:$ORG/$repo"
  git config --global --add "$key" "ssh://git@github.com/$ORG/$repo"
done

# --- 4. Check each key, then clone or update -----------------------------------------------
failed=()
for row in "${REPOS[@]}"; do
  IFS='|' read -r repo suffix dest _ <<<"$row"
  host=$(alias_of "$repo")
  if [[ ! -f "$SSH_DIR/deploy_${suffix}" ]]; then
    echo "✗ $repo: no key at $SSH_DIR/deploy_${suffix}"; failed+=("$repo"); continue
  fi
  # GitHub answers a good key with exit 1 and "Hi <owner>/<repo>! You've successfully authenticated",
  # so capture the text and test it; a pipe would fail under pipefail on ssh's exit 1.
  answer=$(ssh -T -o BatchMode=yes "git@$host" 2>&1 || true)
  if [[ "$answer" != *"successfully authenticated"* ]]; then
    echo "✗ $repo: deploy key not accepted (registered on the repo yet?)"
    echo "    ssh said: ${answer//$'\n'/ | }"
    failed+=("$repo"); continue
  fi
  if [[ -d "$dest/.git" ]]; then
    echo "↻ $repo → $dest"
    git -C "$dest" fetch --all --tags --prune
    git -C "$dest" submodule sync --recursive
    git -C "$dest" submodule update --init --recursive
  else
    echo "↓ $repo → $dest"
    mkdir -p "$(dirname "$dest")"
    git clone --recurse-submodules "git@$host:$ORG/$repo.git" "$dest"
  fi
done

echo
if (( ${#failed[@]} )); then
  echo "Not cloned: ${failed[*]}"
  echo "Register the keys with:  $0 --print-keys   (then run its output where gh is logged in)"
  exit 1
fi
echo "All ${#REPOS[@]} repos are cloned with their submodules."
