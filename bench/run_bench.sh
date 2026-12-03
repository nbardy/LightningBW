#!/bin/bash
# Full OpenBW baseline matrix.  Every step goes through agent-build; the status line is logged before each step.
# Usage: bench/run_bench.sh "data/maps/(2)Destination.scx" > bench/results/run.log 2>&1
cd "$(dirname "$0")/.."
MAP="${1:-data/maps/(2)Destination.scx}"
AB=~/.local/bin/agent-build
BIN=(bench/build/openbw_bench --data data/bw --map "$MAP")
step() { echo "### STATUS $(date +%T)"; $AB --status | grep -E "^(heavy|light|sim|gpu) "; echo "### RUN $*"; "$@"; echo "### EXIT $?"; }
step $AB --light --cpu-cores 1 --max-wait 120 -- "${BIN[@]}" --races tt --mode single --games 1 --frames 3000
step $AB --sim --cpu-cores 1 --max-wait 240 --max-minutes 60 "single tt" -- "${BIN[@]}" --races tt --mode single --games 3
step $AB --sim --cpu-cores 1 --max-wait 240 --max-minutes 60 "snap" -- "${BIN[@]}" --races tt --mode snap
step $AB --sim --cpu-cores 1 --max-wait 240 --max-minutes 60 "mem" -- "${BIN[@]}" --races tt --mode mem
for R in tz zz; do
  step $AB --sim --cpu-cores 1 --max-wait 240 --max-minutes 60 "single $R" -- "${BIN[@]}" --races $R --mode single --games 2
done
for T in 1 2 4 8 10; do
  step $AB --sim --cpu-cores $T --max-wait 240 --max-minutes 60 "scale T=$T" -- "${BIN[@]}" --races tt --mode scale --threads $T --games 3
done
step $AB --sim --cpu-cores 1 --max-wait 240 --max-minutes 30 "profile" -- bash -c '"$@" & P=$!; sleep 3; sample $P 10 -file bench/results/sample.txt; wait $P' _ "${BIN[@]}" --races tt --mode single --games 4
