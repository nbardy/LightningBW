#!/bin/bash
# Micro scenarios: golden traces + seeds (written by the first game of each run) + timing.
cd "$(dirname "$0")/.."
AB=~/.local/bin/agent-build
BIN=(bench/build/openbw_bench_micro --data data/bw --map "data/maps/(2)Destination.scx" --mode micro)
step() { echo "### STATUS $(date +%T)"; $AB --status | grep -E "^(heavy|light|sim|gpu) "; echo "### RUN $*"; "$@"; echo "### EXIT $?"; }
for SC in wraith_muta mvz; do
  step $AB --sim --cpu-cores 1 --max-wait 240 --max-minutes 30 "micro $SC T=1" -- "${BIN[@]}" --scenario $SC --threads 1 --games 200
  step $AB --sim --cpu 75 --max-wait 240 --max-minutes 30 "micro $SC T=10" -- "${BIN[@]}" --scenario $SC --threads 10 --games 1000
done
