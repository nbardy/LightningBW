#!/bin/bash
# sample-based profile of single-thread tt games
cd "$(dirname "$0")/.."
bench/build/openbw_bench --data data/bw --map "data/maps/(2)Destination.scx" --races tt --mode single --games 30 > /dev/null &
P=$!; sleep 4; /usr/bin/sample $P 10 -file bench/results/sample.txt > /dev/null; wait $P
