#!/bin/bash
# A/B for docs/wgsl_l1_v2_report.md: saved bwctl binaries (earlier kernels) vs this worktree's build, run interleaved
# inside ONE GPU job so all see the same contention. batch 16384, both scenarios, gpw 1 at k 0 and k 8, then the
# current build at gpw 4.
# usage: agent-build --gpu-burst --max-wait 30 --max-minutes 4 "wgsl v2 A/B" -- bench/wgsl_v2_ab.sh LABEL=BWCTL ...
set -e
cd "$(dirname "$0")/.."
CUR=./target/release/bwctl
C="contended: gpu-burst"
run() { "$1" lite-wgsl --batch 16384 --gpw "$3" --k "$4" ${5:+--reps $5} --label "$2 $C" | grep -v '^adapter\|^best'; }
for k in 0 8; do
    reps=; [ "$k" = 8 ] && reps=250
    run "$CUR" cur 1 "$k" $reps
    for lb in "$@"; do run "${lb#*=}" "${lb%%=*}" 1 "$k" $reps; done
done
run "$CUR" cur 4 8 250
run "$CUR" cur 4 0
