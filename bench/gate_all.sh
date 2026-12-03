#!/bin/sh
# CPU gate for the default build and the exact GPU path: micro seeds (both scenarios) + TvT parity 1-3.
cd "$(dirname "$0")/.."
for B in target/release/bwctl target/gpupath/release/bwctl; do
  echo "#### $B"
  for s in wraith_muta mvz; do echo "== micro $s"; $B micro --scenario $s --check-seeds data/golden/micro_${s}_seeds.txt 2>&1 | tail -1; done
  for s in 1 2 3; do echo "== tt $s"; $B replay-cmds --prefix data/parity/tt_$s --races tt --seed $s 2>&1 | tail -1; done
done
