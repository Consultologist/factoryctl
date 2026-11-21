# >>> factory build helpers >>>
# Append to the build user's ~/.bashrc (see docs/07-build-helpers.md). Each build has a config file
# in ~/.config/factory-builds/<build>.conf (see config/m39.conf).
# Not inside Claude Code: build sessions run as this user too and must not get these.
if [[ -z "${CLAUDECODE:-}" ]]; then

FACTORY_BUILDS="$HOME/.config/factory-builds"

# Load one build's settings (its .conf) into the calling subshell.
_build_load() {
  local name="${1:-}" conf v
  if [[ -z "$name" ]]; then
    echo "usage: ${FUNCNAME[1]} <build> ...   builds: $(build-list | tr '\n' ' ')" >&2; return 2
  fi
  conf="$FACTORY_BUILDS/$name.conf"
  [[ -r "$conf" ]] || { echo "No build '$name' ($conf is missing)." >&2; return 2; }
  BUILD_NAME=$name BUILD_REPO= BUILD_DRIVER= BUILD_LOGS= BUILD_STOP= BUILD_LOG_GLOB="area-{area}-*.jsonl"
  source "$conf" || return 2
  for v in BUILD_REPO BUILD_DRIVER BUILD_LOGS BUILD_STOP; do
    [[ -n "${!v}" ]] || { echo "$conf does not set $v." >&2; return 2; }
  done
}

# The builds you have set up:  build-list
build-list() {
  local f
  for f in "$FACTORY_BUILDS"/*.conf; do [[ -e "$f" ]] && basename "$f" .conf; done
}

# Start or resume a build:  build-run <build> [first-area]     e.g.  build-run m39 02
build-run() (
  _build_load "${1:-}" || exit; shift
  if [[ -e "$BUILD_STOP" ]]; then
    echo "$BUILD_STOP exists, so the driver would stop at once. Clear it: build-stop $BUILD_NAME --clear" >&2; exit 1
  fi
  git -C "$BUILD_REPO" pull --ff-only || exit
  "$BUILD_REPO/$BUILD_DRIVER" "$@"
)

# Stop a build before its next session:  build-stop <build>     (build-stop <build> --clear withdraws it)
build-stop() (
  _build_load "${1:-}" || exit
  if [[ "${2:-}" == --clear ]]; then
    rm -f "$BUILD_STOP" && echo "$BUILD_NAME: stop request cleared."
  else
    touch "$BUILD_STOP" && echo "$BUILD_NAME: the driver stops when the running session ends."
  fi
)

# Follow what a build's sessions say and do:  build-watch <build> [area]
# Follows the newest log and moves to the next one by itself; Ctrl-C to quit.
# The log names come from BUILD_LOG_GLOB; {area} stands for the area (or * for any).
build-watch() (
  _build_load "${1:-}" || exit
  if [[ -n "${2:-}" && "$BUILD_LOG_GLOB" != *"{area}"* ]]; then
    echo "$BUILD_NAME's log names carry no area (BUILD_LOG_GLOB=$BUILD_LOG_GLOB); watching all of them." >&2
  fi
  pat=${BUILD_LOG_GLOB//"{area}"/${2:-*}}
  newest() { ls -t "$BUILD_LOGS"/$pat 2>/dev/null | head -1; }
  while :; do
    f=$(newest)
    if [[ -z "$f" ]]; then sleep 30; continue; fi
    printf '{"build_file":"%s"}\n' "$f"
    tail -n 20 -F "$f" 2>/dev/null & p=$!
    while [[ "$(newest)" == "$f" ]]; do sleep 30; done
    kill "$p" 2>/dev/null
  done | jq --unbuffered -rR '
    fromjson? | select(type == "object") |
    if .build_file then "\n=== \(.build_file) ===\n"
    else select(.type == "assistant") | .message.content[]?
         | select(.type == "text" or .type == "tool_use")
         | if .type == "text" then .text
           else "→ \(.name): \(.input.command // .input.file_path // .input.description // "")" end
    end'
)

fi
# <<< factory build helpers <<<
