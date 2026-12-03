#!/bin/sh
# rust-gpu -> SPIR-V -> SPIRV-Cross -> MSL. See docs/gpu_toolchain.md.
set -e
cd "$(dirname "$0")"
export RUSTC_WRAPPER=
export PATH="$HOME/.cargo/bin:$PATH"  # rustup cargo must win over Homebrew cargo (needs +nightly)
.tools/bin/cargo-gpu build --shader-crate shader --output-dir out --auto-install-rust-toolchain
for ep in sim_idiom sim_bufstate sim_local sim_aosoa; do
  spirv-cross out/shader.spv --msl --msl-version 30000 --msl-decoration-binding \
    --entry $ep --stage comp --output out/$ep.metal
  # OpArrayLength: SPIRV-Cross reads buffer byte sizes from [[buffer(25)]]; move it to slot 4 (host binds a sizes buffer at binding 4)
  sed -i "" "s/buffer(25)/buffer(4)/" out/$ep.metal
done
