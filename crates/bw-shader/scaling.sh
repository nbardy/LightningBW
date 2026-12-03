#!/bin/sh
# depth -> build time / SPIR-V size. usage: scaling.sh 1 2 3 4
cd "$(dirname "$0")"
for d in "$@"; do
  f=rec$d; [ "$d" = 4 ] && f=
  echo "### depth $d"; timeout 1500 ./build.sh out_d$d "$f" 2>&1 | grep -E "^error|BUILD_SECONDS|spv$" -A4 | head -40
done
