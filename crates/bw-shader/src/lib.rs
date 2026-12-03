//! rust-gpu entry points over bw-sim (docs/gpu_toolchain.md). One lane = one game; word layout AoSoA-32 (`mem::Aosoa`).
#![no_std]
use bw_sim::game::GameState;
use bw_sim::mem::Aosoa;
use bw_sim::tables::Tables;
use spirv_std::glam::UVec3;
use spirv_std::spirv;

/// Micro scenario: `params = [n_games, max_frames, slot0, slot1]`; `out[4*gid..] = [hash_lo, hash_hi, frames, error]`.
#[spirv(compute(threads(32)))]
pub fn bw_micro(
    #[spirv(global_invocation_id)] id: UVec3,
    #[spirv(storage_buffer, descriptor_set = 0, binding = 0)] words: &mut [u32],
    #[spirv(storage_buffer, descriptor_set = 0, binding = 1)] blob: &[u32],
    #[spirv(storage_buffer, descriptor_set = 0, binding = 2)] params: &[u32],
    #[spirv(storage_buffer, descriptor_set = 0, binding = 3)] out: &mut [u32],
) {
    let gid = id.x as usize;
    if gid >= params[0] as usize {
        return;
    }
    let t = Tables::from_blob(blob);
    let mut g = GameState::new(Aosoa::lane(words, gid), &t);
    let r = bw_sim::micro_lane::run_micro(&mut g, params[2] as i32, params[3] as i32, params[1]);
    out[gid * 4] = r.hash as u32;
    out[gid * 4 + 1] = (r.hash >> 32) as u32;
    out[gid * 4 + 2] = r.frames;
    out[gid * 4 + 3] = r.error;
}
