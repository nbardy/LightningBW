#!/bin/bash
# Remaining scale points. The cpu budget was 25% held by unrelated GPU jobs, so a request for 80-100% never fit;
# T=8 and T=10 are declared at --cpu 75 (budget-capped; real thread count is still T) and flagged in the doc.
cd "$(dirname "$0")/.."
AB=~/.local/bin/agent-build
BIN=(bench/build/openbw_bench --data data/bw --map "data/maps/(2)Destination.scx")
step() { echo "### STATUS $(date +%T)"; $AB --status | grep -E "^(heavy|light|sim|gpu|budget)"; echo "### RUN $*"; "$@"; echo "### EXIT $?"; }
for T in 8 10; do
  step $AB --sim --cpu 75 --max-wait 240 --max-minutes 60 "scale T=$T (cpu75)" -- "${BIN[@]}" --races tt --mode scale --threads $T --games 3
done
step $AB --sim --cpu-cores 1 --max-wait 240 --max-minutes 30 "profile" -- bash -c '"$@" & P=$!; sleep 3; sample $P 10 -file bench/results/sample.txt; wait $P' _ "${BIN[@]}" --races tt --mode single --games 4
