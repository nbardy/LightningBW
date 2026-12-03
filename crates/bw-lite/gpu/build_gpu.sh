#!/bin/sh
# BW-lite L1 kernel: rust-gpu -> SPIR-V -> SPIRV-Cross -> MSL (docs/gpu_toolchain.md; cargo-gpu from spikes/rustgpu/.tools).
set -e
cd "$(dirname "$0")"
export RUSTC_WRAPPER=
export PATH="$HOME/.cargo/bin:$PATH"
../../../spikes/rustgpu/.tools/bin/cargo-gpu build --shader-crate shader --output-dir out --auto-install-rust-toolchain
spirv-cross out/bwlite_shader.spv --msl --msl-version 30000 --msl-decoration-binding --entry lite_l1 --stage comp --output out/lite_l1.metal
# OpArrayLength: SPIRV-Cross reads buffer sizes from [[buffer(25)]]; the host binds a sizes buffer at binding 4.
sed -i "" "s/buffer(25)/buffer(4)/" out/lite_l1.metal
