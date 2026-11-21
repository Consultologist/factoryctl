#!/usr/bin/env bash
# Copy Playwright's browsers to the build server, which cannot download them itself.
#
# Run this ON THE LAPTOP. Playwright's download CDN (cdn.playwright.dev) refuses the build
# server's location ("this service is not available in your location", HTTP 403), so the browsers
# are downloaded here and copied over. The browser files are the same for every Linux machine.
#
#   BUILD_HOST=<agent-alias> ./copy-playwright-browsers.sh Projects/<main-repo>
#   BUILD_HOST=<agent-alias> ./copy-playwright-browsers.sh Projects/worktrees/m39-area-12
#   (example values: BUILD_HOST=factory-build, Projects/Consultologist-Blazor; see example.toml)
#
# What it does:
#   1. on the server: builds the E2E test project, so its Playwright copy is the version the tests use;
#   2. copies that Playwright copy (its Node.js and CLI) here, so the download is EXACTLY that version;
#   3. downloads Chromium, its headless shell and FFmpeg here, into a temporary folder;
#   4. copies them to the server's ~/.cache/ms-playwright (the build user's only) and unpacks them;
#   5. asks the server's Playwright whether anything is still missing: browsers, then system libraries.
#
# Needs: the SSH connection to the build user open first (docs/03-ssh.md), and `ssh` / `scp` that are the
# real ones (Warp's shell function is bypassed with `command`).
#
# Settings (environment, all optional):
#   BUILD_HOST   the SSH alias of the build user          (required)
#   E2E_PROJECT  the E2E test project, in the checkout     (default tests/Consultologist.Web.E2E.Tests)
#   E2E_OUTPUT   its Release output, in the checkout       (default build/bin/Consultologist.Web.E2E.Tests/Release/net10.0)
set -euo pipefail

HOST="${BUILD_HOST:?set BUILD_HOST to the SSH alias of the build user (example: factory-build)}"
CHECKOUT="${1:?give the checkout on the server, relative to its home (example: Projects/Consultologist-Blazor)}"
PROJECT="${E2E_PROJECT:-tests/Consultologist.Web.E2E.Tests}"
OUTPUT="${E2E_OUTPUT:-build/bin/Consultologist.Web.E2E.Tests/Release/net10.0}"

work=$(mktemp -d "${TMPDIR:-/tmp}/pw-transfer.XXXXXX")
trap 'rm -rf "$work"' EXIT

say() { printf '\n== %s\n' "$*"; }

say "Checking the connection to $HOST"
command ssh -o BatchMode=yes "$HOST" true \
  || { echo "Cannot reach $HOST without a prompt. Open the connection first (docs/03-ssh.md)." >&2; exit 1; }

say "1. Building the E2E project on $HOST ($CHECKOUT)"
command ssh "$HOST" "cd '$CHECKOUT' && dotnet build '$PROJECT' -c Release -v quiet -nologo" | tail -3

say "2. Copying the server's Playwright copy here"
command scp -q -r "$HOST:$CHECKOUT/$OUTPUT/.playwright" "$work/driver"
node="$work/driver/node/linux-x64/node"
cli="$work/driver/package/cli.js"
[[ -x "$node" && -f "$cli" ]] || { echo "No Playwright driver in $CHECKOUT/$OUTPUT/.playwright" >&2; exit 1; }
echo "Playwright $("$node" "$cli" --version)"

say "3. Downloading the browsers here"
PLAYWRIGHT_BROWSERS_PATH="$work/browsers" "$node" "$cli" install chromium
ls "$work/browsers"

say "4. Copying them to $HOST:~/.cache/ms-playwright"
tar -C "$work/browsers" -czf "$work/browsers.tgz" .
command scp -q "$work/browsers.tgz" "$HOST:pw-browsers.tgz"
command ssh "$HOST" 'mkdir -p ~/.cache/ms-playwright && tar -C ~/.cache/ms-playwright -xzf ~/pw-browsers.tgz && rm ~/pw-browsers.tgz && ls ~/.cache/ms-playwright'

say "5. Asking the server's Playwright what is still missing"
# Downloads nothing when the browsers are in place; on the server a real download would fail (403).
command ssh "$HOST" "'$CHECKOUT/$OUTPUT/.playwright/node/linux-x64/node' '$CHECKOUT/$OUTPUT/.playwright/package/cli.js' install chromium" \
  && echo "Browsers: in place."
command ssh "$HOST" "'$CHECKOUT/$OUTPUT/.playwright/node/linux-x64/node' '$CHECKOUT/$OUTPUT/.playwright/package/cli.js' install-deps --dry-run chromium" \
  | sed -n '/Missing system dependencies/,$p' | tee "$work/deps.txt"
if [[ -s "$work/deps.txt" ]]; then
  echo
  echo "System libraries are missing. As the ADMIN user on the server, install them:"
  echo "  sudo apt-get install -y --no-install-recommends $(tail -n +2 "$work/deps.txt" | tr -s ' \n' ' ')"
else
  echo "System libraries: none missing."
fi

say "Done. Old browser builds can be removed on the server: ls ~/.cache/ms-playwright"
