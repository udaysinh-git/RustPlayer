#!/usr/bin/env bash
# Draws a few SWF files from Ruffle's test suite (MIT or Apache 2.0) with
# RustPlayer. Where Ruffle has a picture from the real Flash Player, it is
# saved next to ours as NAME.expected.png.
set -euo pipefail

player=$1
out=$2
base=https://raw.githubusercontent.com/ruffle-rs/ruffle/235f3d302677251ab353fa088c8abeb2872885b8
mkdir -p "$out"

draw() {
  curl -sfL --retry 3 -m 30 "$base/$1" -o "$out/$2.swf"
  echo "== $2"
  "$player" info "$out/$2.swf"
  "$player" shot "$out/$2.swf" "$out/$2.png"
}

for name in DefineShape DefineShape3 DefineShape4 DefineSprite; do
  draw "swf/tests/swfs/$name.swf" "$name"
done

visual=tests/tests/swfs/visual
for path in simple_shapes/gradients/gradients simple_shapes/gradients/focal_radial \
  gradient_same_ratios gradient_radial_same_ratios gradient_nonsequential_ratios; do
  name=$(basename "$path")
  draw "$visual/$path/test.swf" "$name"
  curl -sfL --retry 3 -m 30 "$base/$visual/$path/output.expected.png" -o "$out/$name.expected.png"
done
