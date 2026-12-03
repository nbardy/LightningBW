#!/bin/sh
# Full exactness gate for one bwctl binary: micro seeds (64/64 x2) + all 33 full-game recordings in data/parity.
# Usage: bench/parity_all.sh [BWCTL]   (prints one line per check and a final PASS/FAIL count)
cd "$(dirname "$0")/.."
B=${1:-target/release/bwctl}; ok=0; bad=0
for s in wraith_muta mvz; do
  r=$($B micro --scenario $s --check-seeds data/golden/micro_${s}_seeds.txt 2>&1 | tail -1); echo "micro $s: $r"
  case "$r" in "64/64 seeds match") ok=$((ok+1));; *) bad=$((bad+1));; esac
done
for p in tt:1:12 tz:1:12 zz:1:3 tp:1:3 pt:1:1 zp:1:1 pp:1:1; do
  R=${p%%:*}; N=${p##*:}
  for S in $(seq 1 $N); do
    r=$($B replay-cmds --prefix data/parity/${R}_$S --races $R --seed $S 2>&1 | grep -E "^(MATCH|DIVERGED|SIM ERROR)" | head -1); echo "$R $S: $r" | cut -c1-110
    case "$r" in MATCH*) ok=$((ok+1));; *) bad=$((bad+1));; esac
  done
done
echo "GATE $B: $ok pass, $bad fail"
[ $bad = 0 ]
