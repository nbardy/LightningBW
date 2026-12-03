#!/bin/sh
# Usage: bench/parity.sh RACES SEED   (records with openbw_bench, replays with bwctl; prints MATCH / DIVERGED ...)
set -e
cd "$(dirname "$0")/.."
R=$1; S=$2; P=data/parity/${R}_${S}
[ -f $P.cmds ] || bench/build/openbw_bench --data data/bw --map "data/maps/(2)Destination.scx" --races $R --mode record --seed $S --out $P >/dev/null
target/release/bwctl replay-cmds --prefix $P --races $R --seed $S
