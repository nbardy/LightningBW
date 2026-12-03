#!/bin/sh
# usage: bench_cpu.sh -- CPU-only timing, 10 threads (run under `agent-build --sim --cpu-cores 10`)
cd "$(dirname "$0")"; export CPU_ONLY=1 CPU_THREADS=10
for n in 1024 4096 16384 32768; do echo "== n=$n"; target/release/host out/sim_idiom.metal sim_idiom $n 256 64 end 1 | grep ^CPU; done
