//! BW-lite L1 GPU kernel: one 32-thread workgroup (= one simdgroup) per game, lane = unit slot.
//! The lane functions are the very same Rust as the CPU reference (`bw_lite::lane_*`); the snapshot arrays they
//! read live in threadgroup memory, and a barrier separates phases. Toolchain: docs/gpu_toolchain.md.
#![no_std]
use bw_lite::{lane_act, lane_damage, lane_react, lane_sep, Ev, Tables, Theta, Unit, N};
use spirv_std::arch::workgroup_memory_barrier_with_group_sync as barrier;
use spirv_std::glam::UVec3;
use spirv_std::spirv;

/// params: [n_games, max_frames, seed_base, theta x 8 (sep_k, air_k, dmg_off, fly_off, fly_turn8, miss, retaliate, walk_pct)]
#[spirv(compute(threads(32)))]
pub fn lite_l1(
    #[spirv(local_invocation_id)] lid: UVec3,
    #[spirv(workgroup_id)] wid: UVec3,
    #[spirv(storage_buffer, descriptor_set = 0, binding = 0)] init: &[Unit],
    #[spirv(storage_buffer, descriptor_set = 0, binding = 1)] tables: &Tables,
    #[spirv(storage_buffer, descriptor_set = 0, binding = 2)] params: &[i32],
    #[spirv(storage_buffer, descriptor_set = 0, binding = 3)] out: &mut [i32],
    #[spirv(workgroup)] cur: &mut [Unit; N],
    #[spirv(workgroup)] nxt: &mut [Unit; N],
    #[spirv(workgroup)] evs: &mut [[Ev; 2]; N],
) {
    let j = lid.x as usize;
    let game = wid.x as usize;
    if game >= params[0] as usize {
        return;
    }
    let max_frames = params[1];
    let seed = (params[2] as u32).wrapping_add(game as u32);
    let th = Theta { sep_k: params[3], air_k: params[4], dmg_off: params[5], fly_off: params[6], fly_turn8: params[7], miss: params[8], retaliate: params[9], walk_pct: params[10], block: params[11], block_slack: params[12], bounce_first: params[13], bounce_off: params[14], hit_margin: params[15], aoe: params[16], aoe_r: params[17], halt_range: params[18], auto_latest: params[19], hyst: params[20], box_find: params[21] };
    cur[j] = init[j];
    barrier();
    let mut f = 0;
    let mut c0 = N as i32;
    let mut c1 = N as i32;
    while f < max_frames {
        let a = lane_act(j, &*cur, tables, &th, f, seed, &mut evs[j]);
        nxt[j] = a;
        barrier();
        let (dx, dy) = lane_sep(j, &*nxt, tables, &th);
        barrier();
        nxt[j].x += dx;
        nxt[j].y += dy;
        barrier();
        let own = nxt[j];
        let c = lane_damage(j, &own, &*evs, tables, f);
        cur[j] = c;
        barrier();
        let au = lane_react(j, &*cur, tables, &th);
        barrier();
        cur[j].auto = au;
        barrier();
        f += 1;
        c0 = 0;
        c1 = 0;
        let mut k = 0;
        while k < N {
            if cur[k].alive != 0 {
                if cur[k].owner == 0 {
                    c0 += 1;
                } else {
                    c1 += 1;
                }
            }
            k += 1;
        }
        if c0 == 0 || c1 == 0 {
            break;
        }
    }
    if j == 0 {
        out[game * 4] = f;
        out[game * 4 + 1] = c0;
        out[game * 4 + 2] = c1;
    }
}
