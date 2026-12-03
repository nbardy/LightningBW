#!/bin/sh
# CPU gate for one bwctl binary (default: the exact GPU code path; build it with `--no-default-features --features
# gpu_path --target-dir target/gpupath`): micro seeds (both scenarios) + TvT parity 1-3.
# Exits non-zero on any failure.
cd "$(dirname "$0")/.." || exit 2
B=${1:-target/gpupath/release/bwctl}; bad=0
[ -x "$B" ] || { echo "GATE $B: FAIL (no such binary)"; exit 1; }
# check LABEL WANTED_REGEX CMD...: passes only if CMD exits 0 and prints a line matching the regex
check() {
  label=$1; want=$2; shift 2
  out=$("$@" 2>&1); rc=$?
  line=$(printf '%s\n' "$out" | grep -E "$want" | head -1)
  if [ $rc = 0 ] && [ -n "$line" ]; then echo "== $label: $line" | cut -c1-120
  else echo "== $label: FAIL (exit $rc)"; printf '%s\n' "$out" | tail -5; bad=1; fi
}
for s in wraith_muta mvz; do check "micro $s" '^64/64 seeds match$' "$B" micro --scenario $s --check-seeds data/golden/micro_${s}_seeds.txt; done
for s in 1 2 3; do check "tt $s" '^MATCH' "$B" replay-cmds --prefix data/parity/tt_$s --races tt --seed $s; done
[ $bad = 0 ] && echo "GATE $B: PASS" || echo "GATE $B: FAIL"
exit $bad
