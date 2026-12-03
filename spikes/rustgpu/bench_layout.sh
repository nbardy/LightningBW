#!/bin/sh
# usage: bench_layout.sh -- GPU sweep; run under `agent-build --gpu`. 256 frames, 64 frames/dispatch, readback at end.
cd "$(dirname "$0")"; H=target/release/host
for n in 1024 4096 16384 65536; do
  cpu=1; [ $n -gt 16384 ] && cpu=0
  for cfg in "sim_idiom:" "sim_aosoa:" "sim_idiom:1" "sim_aosoa:1"; do
    e=${cfg%%:*}; ts=${cfg##*:}
    if [ -n "$ts" ]; then export TILE_SAME=1; else unset TILE_SAME; fi
    echo "== n=$n $e tile_same=${ts:-0}"
    $H out/$e.metal $e $n 256 64 end $cpu | grep -E "^CPU|GPU|PASS|FAIL"
  done
done
