#!/usr/bin/env bash
# Times a few busy files with this build and with the newest one from main.
set -euo pipefail

new=$(realpath "$1")
work=$(mktemp -d)
python3 -I "$(dirname "$0")/speed.py" "$work"
"$new" build "$(dirname "$0")/speed/Physics.as" "$work/physics.swf"
"$new" build "$(dirname "$0")/speed/Shapes.as" "$work/shapes.swf"
players=("$new")
run=$(gh run list -b main -w CI -s success -L 1 --json databaseId -q '.[0].databaseId') || run=
if [ -n "$run" ] && timeout 60 gh run download "$run" -n rustplayer-Linux -D "$work/main"; then
  chmod +x "$work/main/rustplayer"
  players+=("$work/main/rustplayer")
fi

# Best of three, in milliseconds.
best() {
  local least=999999 from took
  for _ in 1 2 3; do
    from=$(date +%s%N)
    timeout 20 "$@" >"$work/out" 2>&1 || { cat "$work/out" >&2; return 1; }
    took=$((($(date +%s%N) - from) / 1000000))
    if [ "$took" -lt "$least" ]; then least=$took; fi
  done
  echo "$least"
}

{
  echo "### Speed in milliseconds"
  echo '| File | This build | main |'
  echo '| --- | --- | --- |'
  for name in properties calls classes physics picture scaled shapes; do
    row="| $name"
    for player in "${players[@]}"; do
      case $name in
        shapes) row+=" | $(best "$player" shot "$work/$name.swf" "$work/out.png" 20)" ;;
        picture | scaled) row+=" | $(best "$player" shot "$work/$name.swf" "$work/out.png" 120)" ;;
        *) row+=" | $(best "$player" trace "$work/$name.swf" 1)" ;;
      esac
    done
    echo "$row |"
    if [ "$name" = properties ]; then grep -qx 0.5 "$work/out" || { cat "$work/out"; exit 1; }; fi
  done
} | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
