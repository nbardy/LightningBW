//! BW-lite L2 mining (design section 4, "mining"): per-worker cycle times, no per-frame state. A load takes
//! `trip(patch) + service + crowd(n)` frames, where `trip` is affine in the patch's distance from the depot and
//! `crowd(n) = crowd * n^2 / 256` is the measured delay from workers blocking each other at patches and the depot
//! (exact engine: per-worker cycle grows as ~0.155 n^2 frames, `bwctl lite-econ`). Deliveries are counted in closed
//! form, so a whole base costs O(workers) per query and sleeps between decision points.
pub const MAX_PATCH: usize = 9;

/// Calibrated against the exact engine. All integers.
#[derive(Clone, Copy, Debug)]
pub struct MineParams {
    /// round-trip travel frames = trip_a + 2 * distance / speed: `trip_a` is the fixed turning/stopping/pickup cost
    pub trip_a: i32,
    /// worker top speed, fp8 px/frame (flingy / iscript derived, not fitted)
    pub speed: i32,
    /// frames a worker occupies its patch per load (mining plus hand-off)
    pub service: i32,
    /// crowding delay per load = crowd * n^2 / 256 frames, n = workers on the base
    pub crowd: i32,
    /// minerals per load
    pub load: i32,
    /// extra frames before the very first delivery (starting workers begin away from the patches)
    pub start: i32,
}

impl MineParams {
    pub const DEFAULT: MineParams = MineParams { trip_a: 38, speed: 1280, service: 87, crowd: 40, load: 8, start: 50 };
}

/// Frames of one mining cycle for a worker on patch `pi` with `n` workers on the base.
pub fn cycle(p: &MineParams, dist: &[i32], pi: usize, n: usize) -> i32 {
    p.trip_a + 2 * dist[pi] * 256 / p.speed + p.service + p.crowd * (n * n) as i32 / 256
}

/// Minerals delivered by `n` workers by frame `at` (worker k mines patch k % patches; `dist[i]` = depot-to-patch px).
pub fn mined_by(p: &MineParams, dist: &[i32], n: usize, at: i32) -> i32 {
    let np = dist.len().min(MAX_PATCH);
    let mut total = 0;
    let mut k = 0;
    while k < n {
        let c = cycle(p, dist, k % np, n);
        // first delivery after one full uncontended cycle, then one per cycle
        let first = p.trip_a + 2 * dist[k % np] * 256 / p.speed + p.service + p.start;
        if at >= first {
            total += p.load * (1 + (at - first) / c);
        }
        k += 1;
    }
    total
}

/// Steady-state income of `n` workers, minerals per frame in fp8 (used when the worker count changes over a game).
pub fn rate_fp8(p: &MineParams, dist: &[i32], n: usize) -> i32 {
    let np = dist.len().min(MAX_PATCH);
    let mut r = 0;
    let mut k = 0;
    while k < n {
        r += p.load * 256 / cycle(p, dist, k % np, n);
        k += 1;
    }
    r
}

/// A producer (barracks, command center...) works through its queue serially: returns the completion frame of an
/// item enqueued at `now` that takes `build_time` frames, and advances the producer's busy-until frame.
pub fn enqueue(busy_until: &mut i32, now: i32, build_time: i32) -> i32 {
    let start = if *busy_until > now { *busy_until } else { now };
    *busy_until = start + build_time;
    *busy_until
}
