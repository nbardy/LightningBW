//! BW-Lightning: GPU-native rollout engines where one lane runs one whole game. This crate is the integer-only CPU
//! reference; `gpu/macro.wgsl` and `gpu/micro.wgsl` are line-for-line ports checked word-for-word on the full state.
//! No divides, no floats: every ratio is a table built by the host (`bwctl lightning-gpu`).
#![no_std]

pub mod mac;
pub mod micro;

/// Counter-based RNG shared with BW-lite: `hash(seed, time, serial, site)`.
pub use bw_lite::rng;

/// FNV-1a over state words (the parity digest).
pub fn hash(words: &[u32]) -> u32 {
    let mut h = 0x811c_9dc5u32;
    for &w in words {
        h = (h ^ w).wrapping_mul(0x0100_0193);
    }
    h
}
