#!/bin/bash
# Parity gate for docs/wgsl_l1_v3_report.md: table_check plus bit-exact games (final unit-state hash included) at batch
# 1024 for both scenarios, k 0 and k 8 (episodes 0 and 1), gpw 1, 2, 4, then thetas that reach the paths the default
# one leaves cold (air repulse; stronger separation and negative block slack for the cell filter; centre-based finder).
# usage: agent-build --gpu-burst --max-wait 30 --max-minutes 5 "wgsl v3 parity" -- bench/wgsl_v3_parity.sh
cd "$(dirname "$0")/.."
fail=0
run() { ./target/release/bwctl lite-wgsl --batch 1024 --reps 1 "$@" --label "parity contended: gpu-burst" || fail=1; }
for k in 0 8; do
    for g in 1 2 4; do run --k $k --gpw $g; done
done
for k in 0 8; do
    run --k $k --scenario wraith_muta --theta air_k=1
    run --k $k --scenario mvz --theta sep_k=120,block_slack=-4
    run --k $k --theta box_find=0,bounce_first=0,hyst=8
done
echo "parity script exit $fail"
exit $fail
