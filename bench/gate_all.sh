#!/bin/sh
# CPU gate for the default build and the exact GPU path: micro seeds (both scenarios) + TvT parity 1-3.
# Exits non-zero if any check fails (including a binary that is missing or crashes).
cd "$(dirname "$0")/.." || exit 2
bad=0
for B in target/release/bwctl target/gpupath/release/bwctl; do
  echo "#### $B"
  bench/gate_gpupath.sh "$B" || bad=1
done
[ $bad = 0 ] && echo "GATE ALL: PASS" || echo "GATE ALL: FAIL"
exit $bad
