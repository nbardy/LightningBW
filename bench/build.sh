#!/bin/sh
# Build openbw_bench.  Usage: bench/build.sh   (wrap with: ~/.local/bin/agent-build --light --cpu-cores 2 -- bench/build.sh)
# THIRD_PARTY (default: third_party/ of this checkout) holds openbw; OUT (default: bench/build) receives the binary.
set -e
HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(dirname "$HERE")"
OUT="${OUT:-$HERE/build}"
mkdir -p "$OUT"
${CXX:-clang++} -std=c++17 -O3 -mcpu=apple-m4 -DNDEBUG -pthread -w \
  -I"${THIRD_PARTY:-$ROOT/third_party}/openbw" "$HERE/bench.cpp" -o "$OUT/openbw_bench" -g
echo "built $OUT/openbw_bench"
