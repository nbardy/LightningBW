//! bw-sim: OpenBW re-implemented as pointer-free state + free functions over an accessor API, valid for rust-gpu.
//!
//! * `layout`  : every mutable word of one game (caps and bytes justified there). `mem`: storage back-ends.
//! * `game`    : `GameState` = words + shared `tables::Tables`; `get/set/get_at/set_at`, intrusive `List` ops.
//! * `enums`, `consts`: generated from bwenums.h / game_types.h / data_types.h and bwgame.h's static tables.
//! * one module per subsystem (mirrors bwgame.h); `frame` is the driver; `hash` is the golden-trace hash.
//! * docs/port_map.md lists every stub, its bwgame.h lines and its wave-2 owner.
//!
//! Rules for code in this crate: no_std, no alloc, no recursion, no dyn, no pointers (u16 slots + `NIL`), no panics
//! (use `GameState::fail`), fixed arrays only, wrapping arithmetic as C++ `int` would, i64 only at audited sites.
#![cfg_attr(not(feature = "std"), no_std)]
#![recursion_limit = "512"]
#![allow(clippy::all, non_snake_case, unused_imports)]

// `skip` is a CPU-only fast path; the GPU-path build must stay the exact GPU code (`--no-default-features` in bwctl).
#[cfg(all(feature = "skip", any(feature = "gpu_path", feature = "gpu")))]
compile_error!("feature `skip` is CPU-only: build gpu_path/gpu without it (bwctl: --no-default-features --features gpu_path)");

pub mod consts;
pub mod enums;
pub mod game;
pub mod hash;
pub mod ids;
pub mod layout;
pub mod mem;
#[cfg(feature = "std")]
pub mod owned;
pub mod oracle;
pub mod micro_lane;
pub mod tables;
pub mod types;

pub mod actions;
pub mod collision_repulse;
pub mod common;
pub mod flingy_movement;
pub mod frame;
pub mod game_init;
pub mod iscript;
pub mod orders_build_production;
pub mod orders_combat;
pub mod orders_worker;
pub mod pathfinding;
#[cfg(feature = "profile")]
pub mod prof;
pub mod rng;
#[cfg(feature = "skip")]
pub mod skip;
pub mod spells_tech;
pub mod sprites_images;
pub mod unit_finder;
pub mod unit_lifecycle;
pub mod vision_fog_creep;
pub mod weapons_bullets_damage;
