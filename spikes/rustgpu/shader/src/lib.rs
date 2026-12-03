#![no_std]
use sim::{Game, Unit};
use spirv_std::glam::UVec3;
use spirv_std::spirv;

// Two entry points, one SPIR-V module: `sim_idiom` = idiomatic Rust (loop-carried locals, early returns),
// `sim_bufstate` = the spike's naga-workaround kernel (loop state in storage buffers).
macro_rules! kernel {
    ($name:ident, $run:path) => {
        #[spirv(compute(threads(64)))]
        pub fn $name(
            #[spirv(global_invocation_id)] id: UVec3,
            #[spirv(storage_buffer, descriptor_set = 0, binding = 0)] games: &mut [Game],
            #[spirv(storage_buffer, descriptor_set = 0, binding = 1)] units: &mut [Unit],
            #[spirv(storage_buffer, descriptor_set = 0, binding = 2)] code: &[u32],
            #[spirv(storage_buffer, descriptor_set = 0, binding = 3)] params: &[u32], // [n_games, frames]
        ) {
            let gid = id.x as usize;
            if gid < params[0] as usize {
                $run(games, units, code, gid, params[1]);
            }
        }
    };
}
kernel!(sim_idiom, sim::run_game);
kernel!(sim_bufstate, sim::bufstate::run_game);
kernel!(sim_local, sim::local::run_game);

#[spirv(compute(threads(64)))]
pub fn sim_aosoa(
    #[spirv(global_invocation_id)] id: UVec3,
    #[spirv(storage_buffer, descriptor_set = 0, binding = 0)] games: &mut [u32],
    #[spirv(storage_buffer, descriptor_set = 0, binding = 1)] units: &mut [u32],
    #[spirv(storage_buffer, descriptor_set = 0, binding = 2)] code: &[u32],
    #[spirv(storage_buffer, descriptor_set = 0, binding = 3)] params: &[u32],
) {
    let gid = id.x as usize;
    if gid < params[0] as usize {
        sim::aosoa::run_game(games, units, code, gid, params[1]);
    }
}
