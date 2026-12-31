#!/usr/bin/env bash
# Runs the ActionScript 3 programs from Ruffle's test suite and compares what
# they print with what the real Flash Player printed. They are downloaded for the
# check and not kept: avm2 is MIT or Apache 2.0, from_avmplus is MPL 2.0.
# Fails if fewer pass than the number in conformance-baseline.txt.
set -euo pipefail

player=$(realpath "$1")
revision=$(grep -o '[0-9a-f]\{40\}' "$(dirname "$0")/samples.sh" | head -1)
baseline=$(cat "$(dirname "$0")/conformance-baseline.txt")
converter=$(realpath "$(dirname "$0")/input.py")
work=$(mktemp -d)
report=$(realpath -m "$2")

fetch() {
  rm -rf "$work/ruffle"
  git init -q "$work/ruffle"
  cd "$work/ruffle"
  git remote add origin https://github.com/ruffle-rs/ruffle
  git sparse-checkout set --no-cone /tests/tests/swfs/avm2/ /tests/tests/swfs/from_avmplus/
  timeout 60 git fetch -q --depth 1 --filter=blob:none origin "$revision" &&
    timeout 120 git checkout -q FETCH_HEAD
}
# Downloads sometimes stall, so give up early and try again.
fetch || fetch || fetch
echo "Test suite downloaded after $SECONDS seconds"
cd tests/tests/swfs

check() {
  local dir=$1 result frames
  local out
  out=$(mktemp)
  frames=$(sed -n 's/^num_\(ticks\|frames\) *= *\([0-9]*\).*/\2/p' "$dir/test.toml" | head -1)
  local input=()
  if [ -f "$dir/input.json" ]; then
    python3 -I "$converter" "$dir/input.json" >"$out.steps" && input=("$out.steps")
  fi
  timeout -k 2 20 "$player" trace "$dir/test.swf" "${frames:-1}" "${input[@]}" >"$out" 2>"$out.err" && result=0 || result=$?
  if diff -q --strip-trailing-cr "$dir/output.txt" "$out" >/dev/null; then
    echo "PASS $dir"
  else
    local why
    why=$(head -c 300 "$out.err" | tr '\n' ' ')
    if [ -z "$why" ]; then
      why=$(diff --strip-trailing-cr "$dir/output.txt" "$out" | sed -n 2,5p | cut -c1-120 | tr '\n' ' ') || true
    fi
    [ "$result" -ge 100 ] && why="CRASH $result $why"
    echo "FAIL $dir | $why"
  fi
  rm -f "$out" "$out.err" "$out.steps"
}
export -f check
# Keep a runaway program from using up the machine's memory.
ulimit -v 4000000
export player converter

find avm2 from_avmplus -name output.txt -printf '%h\n' | sort |
  xargs -P 4 -I{} bash -c '[ -f "$1/test.swf" ] && check "$1" || true' _ {} | sort -k2 >"$report"

passed=$(grep -c '^PASS' "$report" || true)
total=$(wc -l <"$report")
{
  echo "### ActionScript 3 tests: $passed of $total pass"
  echo '| Group | Pass | Total |'
  echo '| --- | --- | --- |'
  awk '{ split($2, p, "/"); g = p[1]; if (p[1] == "from_avmplus") g = p[2] "/" p[3]
         total[g]++; if ($1 == "PASS") pass[g]++ }
       END { for (g in total) printf "| %s | %d | %d |\n", g, pass[g], total[g] }' "$report" | sort
} | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
echo "Finished after $SECONDS seconds"
echo "Most common failures:"
grep '^FAIL' "$report" | cut -d'|' -f2- | cut -c1-110 | sort | uniq -c | sort -rn | head -60 || true
if [ "$passed" -lt "$baseline" ]; then
  echo "Expected at least $baseline to pass."
  exit 1
fi
