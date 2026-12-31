#!/usr/bin/env bash
# Opens the studio on a virtual screen, plays the example game from it and saves
# pictures. Fails if the studio or the game does not start.
set -euo pipefail

programs=$(realpath "$1")
out=$(realpath -m "$2")
mkdir -p "$out"
work=$(mktemp -d)
cp -r examples/dodge "$work/dodge"
export DISPLAY=:77 HOME="$work" LIBGL_ALWAYS_SOFTWARE=1
unset WAYLAND_DISPLAY
Xvfb :77 -screen 0 1280x800x24 >/dev/null 2>&1 &
screen=$!
trap 'kill $(jobs -p) 2>/dev/null || true' EXIT

# Waits for a window by its name.
window() {
  for _ in $(seq 60); do
    xdotool search --onlyvisible --name "$1" 2>/dev/null | head -1 | grep . && return
    sleep 0.5
  done
  echo "There is no window called $1" >&2
  return 1
}

until xdotool getmouselocation >/dev/null 2>&1; do
  kill -0 "$screen"
  sleep 0.2
done
"$programs/rustplayer-studio" "$work/dodge/Dodge.rpproj" 2>"$work/log" &
studio=$!
main=$(window "RustPlayer Studio") || { cat "$work/log"; exit 1; }
xdotool windowmove "$main" 0 0 windowsize "$main" 1280 800
xdotool windowfocus "$main"
sleep 3
import -window root "$out/studio.png"

xdotool key F5
game=$(window "Dodge.swf") || { import -window root "$out/studio-failed.png"; cat "$work/log"; exit 1; }
sleep 3
import -window root "$out/studio-playing.png"
test -s "$work/dodge/out/Dodge.swf"
xdotool windowfocus "$main"
xdotool key shift+F5
sleep 1
if xdotool search --onlyvisible --name "Dodge.swf" >/dev/null 2>&1; then
  echo "Stop did not close the game $game"
  exit 1
fi

# A mistake shows up without playing.
xdotool mousemove 700 200 click 1
sleep 0.5
xdotool type --delay 30 'oops oops'
sleep 3
import -window root "$out/studio-mistake.png"
grep -q 'oops oops' "$work/dodge/Dodge.as" || { echo "What was typed was not saved"; exit 1; }

kill -0 "$studio"
# Without a project it shows the start page.
kill "$studio"
wait "$studio" || true
while xdotool search --name "RustPlayer Studio" >/dev/null 2>&1; do sleep 0.2; done
"$programs/rustplayer-studio" 2>>"$work/log" &
main=$(window "RustPlayer Studio")
xdotool windowmove "$main" 0 0 windowsize "$main" 1280 800
sleep 2
import -window root "$out/studio-start.png"
