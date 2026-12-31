#!/usr/bin/env bash
# Compiles the ActionScript 3 sources in Ruffle's test suite with our own
# compiler, runs the results and compares what they print with what the real
# Flash Player printed for the original SWF. The files are only downloaded for
# the check: those under avm2 are MIT or Apache 2.0, from_avmplus is MPL 2.0.
# Fails if fewer work than the number in compile-baseline.txt.
set -euo pipefail

player=$(realpath "$1")
report=$(realpath -m "$2")
baseline=$(cat "$(dirname "$0")/compile-baseline.txt")
revision=$(grep -o '[0-9a-f]\{40\}' "$(dirname "$0")/samples.sh" | head -1)
work=$(mktemp -d)

fetch() {
  rm -rf "$work/ruffle"
  git init -q "$work/ruffle"
  cd "$work/ruffle"
  git remote add origin https://github.com/ruffle-rs/ruffle
  git sparse-checkout set --no-cone /tests/tests/swfs/avm2/
  timeout 60 git fetch -q --depth 1 --filter=blob:none origin "$revision" &&
    timeout 120 git checkout -q FETCH_HEAD
}
fetch || fetch || fetch
cd tests/tests/swfs

# In the original files the main timeline makes an object of a Test that is not a
# movie itself. Print a class that does the same.
starter() {
  local call="new Test()" needs
  needs=$(grep -oE 'function Test ?\([^)]*' "$1" | head -1 | cut -d'(' -f2)
  case $needs in
    "" | *=*) ;;
    *tage*) call="new Test(stage)" ;;
    *) call="new Test(this)" ;;
  esac
  local name
  name=$(grep -oE 'public static function (run|test) ?\(\)' "$1" | head -1 | grep -oE 'run|test') &&
    call="Test.$name()"
  echo "package { import flash.display.MovieClip; public class Start extends MovieClip { public function Start() { $call } } }"
}

check() {
  local dir=$1 out why frames main=Test.as
  out=$(mktemp)
  frames=$(sed -n 's/^num_\(ticks\|frames\) *= *\([0-9]*\).*/\2/p' "$dir/test.toml" | head -1)
  if grep -qE 'class Test\b' "$dir/Test.as" && ! grep -qE 'class Test +extends' "$dir/Test.as"; then
    main=Start.as
    starter "$dir/Test.as" >"$dir/$main"
  fi
  if ! timeout 20 "$player" build "$dir/$main" "$out.swf" >"$out" 2>&1; then
    echo "BUILD $dir | $(head -c 300 "$out" | tr '\n' ' ')"
  else
    timeout -k 2 20 "$player" trace "$out.swf" "${frames:-1}" >"$out" 2>"$out.err" || true
    if diff -q --strip-trailing-cr "$dir/output.txt" "$out" >/dev/null; then
      echo "PASS $dir"
    else
      why=$(head -c 200 "$out.err" | tr '\n' ' ')
      why+=$(diff --strip-trailing-cr "$dir/output.txt" "$out" | sed -n 2,4p | cut -c1-120 | tr '\n' ' ') || true
      echo "FAIL $dir | $why"
    fi
  fi
  rm -f "$out" "$out.err" "$out.swf"
}
export -f check starter
ulimit -v 4000000
export player

find avm2 -name Test.as -printf '%h\n' | sort |
  xargs -P 4 -I{} bash -c '[ -f "$1/output.txt" ] && check "$1" || true' _ {} | sort -k2 >"$report"

passed=$(grep -c '^PASS' "$report" || true)
{
  echo "### Compiler: $passed of $(wc -l <"$report") programs compile and print the right thing"
  echo "$(grep -c '^BUILD' "$report" || true) do not compile, $(grep -c '^FAIL' "$report" || true) print something else."
} | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
if [ "$passed" -lt "$baseline" ]; then
  echo "Expected at least $baseline"
  exit 1
fi
