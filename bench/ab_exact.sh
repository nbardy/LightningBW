#!/bin/bash
# Interleaved A/B: C++ OpenBW (bench/build/openbw_bench) vs one or more bwctl binaries (`bench-exact`), same configs.
# Usage: bench/ab_exact.sh ROUNDS CONFIGS BWCTL...   e.g. bench/ab_exact.sh 2 "tt:1 tt:10 wraith_muta:1" target/ab/bwctl_before target/release/bwctl
# CONFIG = scenario:threads. Full games: 3 games/thread at T<=4, 1 game/thread at T=10 (recordings tt/tz 1..12).
# Micro: 200 games at T=1, 1000 games otherwise. Each run is wrapped in agent-build --sim; `agent-build --status` is logged first.
cd "$(dirname "$0")/.."
AB=~/.local/bin/agent-build
CPP=${CPP:-bench/build/openbw_bench}
BAD=0
ROUNDS=$1; CONFIGS=$2; shift 2
# step CMD...: log the budget and the command, print RESULT; a failing command fails the script. Sets SUM.
step() {
  echo "### STATUS $(date +%T) $($AB --status | grep -E '^budget')"; echo "### RUN $*"
  local out rc; out=$("$@" 2>&1); rc=$?
  echo "$out" | grep -E "^(RESULT|FAIL)"
  [ $rc = 0 ] || { echo "### FAILED exit $rc"; BAD=1; }
  SUM=$(echo "$out" | grep '^RESULT' | grep -o 'combined_checksum=[0-9a-f]*' | tail -1)
}
for r in $(seq 1 "$ROUNDS"); do
  for c in $CONFIGS; do
    sc=${c%%:*}; T=${c##*:}
    case $sc in
      wraith_muta|mvz) G=$([ "$T" = 1 ] && echo 200 || echo 1000)
        CARGS=(--mode micro --scenario "$sc" --threads "$T" --games "$G") ;;
      *) G=$([ "$T" -ge 10 ] && echo 1 || echo 3)
        CARGS=(--mode replay-cmds --races "$sc" --threads "$T" --games "$G") ;;
    esac
    CORES=$([ "$T" -ge 8 ] && echo 8 || echo "$T")
    W=($AB --sim --cpu-cores "$CORES" --max-wait 60 --max-minutes 20 "bw-exact-turbo A/B $sc T=$T")
    echo "## round $r config $sc T=$T"
    step "${W[@]}" -- $CPP --data data/bw --map "data/maps/(2)Destination.scx" "${CARGS[@]}"
    REF=$SUM
    for B in "$@"; do
      echo "## bin $B"
      step "${W[@]}" -- "$B" bench-exact --scenario "$sc" --threads "$T" --games "$G"
      [ -n "$SUM" ] && [ "$SUM" = "$REF" ] || { echo "### CHECKSUM differs from C++: $SUM vs $REF"; BAD=1; }
    done
  done
done
exit $BAD
