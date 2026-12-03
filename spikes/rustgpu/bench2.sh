#!/bin/sh
cd "$(dirname "$0")"; H=target/release/host
echo "### sim_local (unit in registers) 4096x1000 MSL"; $H out/sim_local.metal sim_local 4096 1000 1000 end | grep -E "CPU|GPU|PASS|FAIL"
echo "### idiom vs local, occupancy, 200 frames, no CPU ref (ms/frame)"
for n in 1024 4096 8192 16384 32768; do for e in sim_idiom sim_local; do echo "$e n=$n"; $H out/$e.metal $e $n 200 200 end 0 | grep GPU | cut -c1-110; done; done
