#!/bin/bash
# Load-free per-frame cost, same instrument for C++ and bw-sim: whole-process `cycles elapsed` / `instructions retired`
# from `/usr/bin/time -l` at games=G and 2G (1 thread), differenced so load/teardown cancels. Cycles still move with
# memory contention; instructions are deterministic. Usage: bench/cycles_delta.sh "tt:3 wraith_muta:200" BWCTL...
# Wrap the call in `agent-build --sim --cpu-cores 1`.
cd "$(dirname "$0")/.."
CPP=bench/build/openbw_bench
run() { # bin sc games -> "cycles instr frames"
  local b=$1 sc=$2 g=$3 out
  if [ "$b" = cpp ]; then
    case $sc in wraith_muta|mvz) a=(--mode micro --scenario $sc);; *) a=(--mode scale --races $sc);; esac
    out=$( { /usr/bin/time -l $CPP --data data/bw --map "data/maps/(2)Destination.scx" "${a[@]}" --threads 1 --games $g; } 2>&1)
  else
    out=$( { /usr/bin/time -l $b bench-exact --scenario $sc --threads 1 --games $g; } 2>&1)
  fi
  echo "$(echo "$out" | awk '/cycles elapsed/{print $1}') $(echo "$out" | awk '/instructions retired/{print $1}') $(echo "$out" | grep -o 'frames=[0-9]*' | tail -1 | cut -d= -f2)"
}
for c in $1; do
  sc=${c%%:*}; g=${c##*:}; shift_bins=("${@:2}")
  for b in cpp "${shift_bins[@]}"; do
    read c1 i1 f1 <<<"$(run $b $sc $g)"; read c2 i2 f2 <<<"$(run $b $sc $((2*g)))"
    python3 -c "print(f'{\"$sc\":>11} {\"$b\":<28} kcyc/frame {($c2-$c1)/($f2-$f1)/1e3:7.1f}  kinstr/frame {($i2-$i1)/($f2-$f1)/1e3:7.1f}')"
  done
done
