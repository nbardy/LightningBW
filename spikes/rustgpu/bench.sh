#!/bin/sh
# usage: bench.sh  -- sweep run under one GPU slot
cd "$(dirname "$0")"; H=target/release/host
echo "### correctness+timing 4096x1000, one dispatch, MSL"
for e in sim_idiom sim_bufstate; do echo "-- msl $e"; $H out/$e.metal $e 4096 1000 1000 end | grep -E "CPU|pipeline|GPU|PASS|FAIL"; done
echo "### naga path (same SPIR-V)"
for e in sim_idiom sim_bufstate; do echo "-- naga $e"; $H out/shader.spv $e 4096 1000 1000 end | grep -E "pipeline|GPU|PASS|FAIL"; done
echo "### dispatch structure, MSL idiom, 4096 games"
$H out/sim_idiom.metal sim_idiom 4096 1000 1 each 0 | grep GPU
$H out/sim_idiom.metal sim_idiom 4096 1000 1 end 0 | grep GPU
$H out/sim_idiom.metal sim_idiom 4096 1000 100 each 0 | grep GPU
echo "### occupancy sweep, MSL idiom, 200 frames, one dispatch (ms/frame)"
for n in 256 1024 4096 16384 65536; do echo "n=$n"; $H out/sim_idiom.metal sim_idiom $n 200 200 end 0 | grep GPU; done
