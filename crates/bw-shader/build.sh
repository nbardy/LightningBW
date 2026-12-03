#!/bin/sh
# bw-sim -> SPIR-V (docs/gpu_toolchain.md). usage: build.sh [OUTDIR] [cargo features, comma separated]; prints wall time and SPIR-V size.
set -e
cd "$(dirname "$0")"
export RUSTC_WRAPPER=
export PATH="$HOME/.cargo/bin:$PATH"
OUT=${1:-out}; FEAT=${2:-}
S=$(date +%s)
../../spikes/rustgpu/.tools/bin/cargo-gpu build --shader-crate . --output-dir $OUT --auto-install-rust-toolchain --capabilities Int64 --capabilities Int8 --capabilities Int16 ${FEAT:+--features $FEAT}
echo "BUILD_SECONDS $(( $(date +%s) - S )) features=[$FEAT]"
ls -l $OUT/*.spv
