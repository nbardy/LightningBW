#!/bin/sh
# Build openbw_bench.  Usage: bench/build.sh   (wrap with: ~/.local/bin/agent-build --light --cpu-cores 2 -- bench/build.sh)
set -e
HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(dirname "$HERE")"
mkdir -p "$HERE/build"
${CXX:-clang++} -std=c++17 -O3 -mcpu=apple-m4 -DNDEBUG -pthread -w \
  -I"$ROOT/third_party/openbw" "$HERE/bench.cpp" -o "$HERE/build/openbw_bench" -g
echo "built $HERE/build/openbw_bench"
