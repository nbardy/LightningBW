//! Game-major simulation projection and version 1 player-view policy ABI.
mod action;
mod obs;
mod project;
mod slab;

pub use action::*;
pub use obs::*;
pub use project::*;
pub use slab::*;

pub const OBS_ENCODE_WGSL: &str = include_str!("../gpu/obs_encode.wgsl");
