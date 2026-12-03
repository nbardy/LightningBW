#!/bin/bash
# A/B for docs/wgsl_l1_v3_report.md: the saved v2 bwctl vs this worktree's build, alternating inside ONE GPU job so both
# see the same contention. Three rounds, order flipped each round. batch 16384, gpw 1. Both binaries time the same
# dispatch window of the same games (v3 only adds untimed verification around it).
# usage: agent-build --gpu-burst --max-wait 30 --max-minutes 5 "wgsl v3 A/B" -- bench/wgsl_v3_ab.sh K REPS V2_BWCTL
set -e
cd "$(dirname "$0")/.."
K=$1 REPS=$2 V2=$3 V3=./target/release/bwctl
run() { # label binary round scenario
    "$2" lite-wgsl --scenario "$4" --batch 16384 --gpw 1 --k "$K" --reps "$REPS" --label "$1 r$3 contended: gpu-burst" | grep -v '^adapter\|^best\|tables:'
}
for r in 1 2 3; do
    for sc in wraith_muta mvz; do
        if [ $((r % 2)) = 1 ]; then
            run v2 "$V2" $r $sc; run v3 "$V3" $r $sc
        else
            run v3 "$V3" $r $sc; run v2 "$V2" $r $sc
        fi
    done
done
