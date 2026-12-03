#!/bin/sh
# CPU gate for the exact GPU code path: build with `--no-default-features --features gpu_path --target-dir target/gpupath`, then run this.
# Micro seeds (both scenarios) + TvT parity 1-3, then an A/B of replay speed (default vs gpu_path), alternating.
cd "$(dirname "$0")/.."
G=target/gpupath/release/bwctl; D=target/release/bwctl
for s in wraith_muta mvz; do echo "== micro $s"; $G micro --scenario $s --check-seeds data/golden/micro_${s}_seeds.txt 2>&1 | tail -1; done
for s in 1 2 3; do echo "== tt $s"; $G replay-cmds --prefix data/parity/tt_$s --races tt --seed $s 2>&1 | tail -1; done
for i in 1 2; do for b in $D $G; do echo "AB $b"; $b replay-cmds --prefix data/parity/tt_1 --races tt --seed 1 --time-only 2>&1 | grep TIME; done; done
