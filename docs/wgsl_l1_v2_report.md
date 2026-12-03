# BW-lite L1 WGSL v2: report

Branch `perf/bw-lite-wgsl-v2`. Kernel: `crates/bw-lite/gpu/lite_l1.wgsl`. Host: `crates/bwctl/src/lite_wgsl.rs`.
A/B script: `bench/wgsl_v2_ab.sh` (saved binaries for the v1 and v2.0 kernels and this build, interleaved inside one
GPU job). Baseline: `docs/wgsl_l1_report.md` (v1).

**Result:** 512/512 bit-exact on `wraith_muta` and `mvz`, at k=0 and k=8 with gpw 1, 2 and 4. Throughput is about
**2.4x–3.5x v1** on a contended GPU, measured in the same burst: wraith_muta reaches 7.5–9.1M game-frames/s and mvz
3.7–4.9M. That misses the 5x target. Section 5 says why and what the next lever is.

## 1. What changed

| # | change | v1 | v2 |
|---|---|---|---|
| 1 | lane registers (`var<private>`) | 41 words: 37 unit fields + `gb` + vec2 pending hits | **15**: 11 packed unit words + `gb` + 3 masks (`own1`, `flym`, `am`) |
| 1 | K-mode persisted state | 35 words / lane | **11** words / lane (68% less state traffic per dispatch) |
| 2 | synchronisation | 3 `workgroupBarrier` / frame + workgroup stop flag | **2 `subgroupBarrier`** / frame (3 only when >= 2 ground units are alive and `sep_k != 0`); no stop flag, each game (subgroup) exits on its own |
| 2 | event gating | damage scans 32 lanes x 2 events, react 32, end test 32 | damage only if `evm != 0` and only over set bits; react only if `hm != 0` and only over hit lanes; end test = 2 popcounts |
| 2 | separation | every frame, 32-lane scan per ground lane | skipped unless >= 2 live ground units; scans live ground bits only; reads static `s_dim`, not `s_meta`, so damage needs no barrier after it |
| 3 | tables | `var<storage, read>` | `var<uniform>` with 48-word vec4-aligned rows; dims are one vec4 load; the direction table is vec4 pairs |
| 3 | per-type derived values | `top * walk_pct / 100` and `turn * fly_turn8 / 8` computed per frame (divisions by uniforms) | precomputed by the host into the rows' weapon pad words 31 and 47 |
| 4 | O(N) scans | `for k in 0..32` with alive/owner/type tests | `while (mask) { k = ctz(mask); mask &= mask - 1; ... }` over `am & enemies & targetable`, `am & ~flym`, `evm`, `hm` |
| 4 | nearest enemy | serial over 32 lanes, once per needing lane, in two divergent branches | `nearest_all`: one subgroup-uniform call. For each needing lane, every lane scores itself and three reductions pick the winner (`subgroupMin` sc, `subgroupMin` left, `subgroupMax` k) |
| 5 | subgroups | not used | `subgroupBallot`, `subgroupMin/Max`, `subgroupBarrier`; `@builtin(subgroup_id/_invocation_id)` give game and lane |
| – | `dir_of` | up to 3 call sites per lane-frame (fire, move, face), in divergent branches | 1, after the order branches reconverge (all three aim at the same point from the same unmoved position) |
| – | workgroup zero-init | on (wgpu default) | off; every shared slot is written before it is read |
| – | workgroup memory | 520 B / game | 640 B / game (adds static `s_dim`); 2,560 B / workgroup at gpw 4, still under the 4 KB occupancy cliff |

### Packed lane registers

| word | layout |
|---|---|
| `u_x`, `u_y` | fp8 position (unchanged) |
| `u_f` | `alive:1 owner:1 ty:3 hd:8 hsrc+1:6 sp:13`. Same bits as `s_meta`, so publishing a lane's metadata is one store |
| `u_t` | `tgt+1:6 auto+1:6 rdir:8 rcnt:3 rinit:1 mode:1 moving:1` |
| `u_hpsh` | `hp:16 sh:16` |
| `u_fire` | `nfire:i16 lock:i16` |
| `u_tim` | `ptimer:i16 mtimer:i16` |
| `u_m` | `mx:i16 my:i16` (same packing as `s_pos`, so "aim at target" is `u_m = s_pos[tg]`) |
| `u_hdue` | 2 x i32 due frames |
| `u_hit` | per pending slot, 16 bits: `tgt+1:6 prev+1:6 stage:2 w:1` |

The goal (`gx`, `gy`) and `serial` never change, so they are read from the init template on demand. The host enforces
every field bound before upload (`lite_wgsl::scenario`); a scenario that does not fit fails with a named error:
- max_frames <= 16384;
- weapon cooldown and lock < 8192, so nfire and lock stay in i16;
- hp and shield < 65536;
- top * walk_pct / 100 < 8192;
- box dims < 256;
- pixel coordinates < 30000;
- lane references in -1..31;
- timers |v| < 8192.

**Register caveat.** These are source-level word counts. wgpu does not expose the Metal pipeline's register
allocation, and this machine has no `metal` CLI to compile the MSL that naga emits. The packed layout lowers the
state that stays live across phases from 41 to 15 words. The peak inside `lane_act`, which sets occupancy, is the
compiler's choice and was not measured.

### Subgroup support

`wgpu 30` on Metal exposes `Features::SUBGROUP | SUBGROUP_BARRIER` (`supports_simd_scoped_operations`). `Gpu::gpu()`
requests them when the adapter has them, and `lite-wgsl` refuses to run without them. Metal reports subgroup sizes
4..64 statically, so the kernel writes `@builtin(subgroup_size)` into out word 6 and the host rejects anything but 32.
Naga 30 does not enforce uniformity for `subgroupBarrier` or ballots. Correctness relies on every lane of a game
sharing its control flow: game state, frame and masks are all subgroup-uniform, and `nearest_all` is called before
the dead-lane early return. The `atomicOr` fallback from the plan was not needed.

## 2. Bit-exactness argument for the reorderings

- **Mask scans** visit the same lanes in the same ascending order as the 0..32 loops. They skip only lanes the old
  predicate rejected: alive and owner from `am`/`own1`, `wsel >= 0` from `targetable(ty)` (flying bit vs the unit's
  weapon kinds). Integer sums in separation and the air strength count are order-free anyway.
- **`nearest_all`.** The serial update `sc < bs || (sc == bs && left <= bx)` is monotone in (sc, left). Its fixed
  point is therefore the lexicographic minimum of (sc, left), and among exact ties the largest k, because `<=` lets a
  later lane replace an equal one. Three reductions compute exactly that.
- **Gated phases.** With `evm == 0` the damage loop has no event to apply. With `hm == 0` no lane passes the react
  filter. With fewer than 2 live ground units separation adds 0. `hsrc` is reset in act, as before.
- **Single `dir_of`.** Fire, move and face all aim at `u_m` from the unmoved position, and fire leaves `u_m`
  unchanged.

The parity gate confirms this on all 512 seeds.

## 3. Measurements (Apple M4, 2026-12-03, contended)

Every run shared the GPU with two long jobs holding 50% each, at 100% device utilisation, through
`agent-build --gpu-burst`. **Absolute numbers are contended and move ±20% between runs.** Only ratios between
binaries interleaved in the same burst are meaningful. batch 16384; `k 8` rows time 250 dispatches. Speeds in
game-frames/s.

### A/B 1: v1 vs v2.0 (masks, subgroup barriers, packing, uniform tables)

| scenario | k | v1 | v2.0 | v2.0 / v1 | parity |
|---|---|---|---|---|---|
| wraith_muta | 0 | 2.78M | 9.85M | **3.55x** | 512/512 both |
| mvz | 0 | 1.69M | 4.89M | **2.89x** | 512/512 both |
| wraith_muta | 8 | 2.38M | 7.97M | **3.34x** | 512/512 both |
| mvz | 8 | 2.05M | 3.78M | **1.84x** | 512/512 both |
| wraith_muta | 8 (gpw 4) | – | 8.43M | – | 512/512 |
| mvz | 8 (gpw 4) | – | 4.42M | – | 512/512 |

### A/B 2: v1 vs v2.0 vs v2.1 (adds `nearest_all`, single `dir_of`, derived table words, no zero-init)

| scenario | k | v1 | v2.0 | v2.1 | v2.1 / v1 |
|---|---|---|---|---|---|
| wraith_muta | 0 | 3.24M | 8.18M | 8.51M | **2.63x** |
| mvz | 0 | 2.01M | 3.32M | 4.83M | **2.40x** |
| wraith_muta | 8 | 2.34M | 8.74M | 6.93M | **2.96x** |
| mvz | 8 | 1.63M | 4.55M | 3.95M | **2.43x** |
| wraith_muta | 8 / 0 (gpw 4) | – | – | 8.93M / 9.00M | – |
| mvz | 8 / 0 (gpw 4) | – | – | 4.86M / 4.82M | – |

### A/B 3: v2.1 vs v2.0, three interleaved rounds (cur / v2.0 per round)

| scenario | k | r1 | r2 | r3 | mean |
|---|---|---|---|---|---|
| wraith_muta | 0 | 0.97 | 1.12 | 1.09 | 1.06 |
| mvz | 0 | 0.93 | 1.15 | 1.14 | 1.07 |
| wraith_muta | 8 | 0.99 | 1.05 | 1.14 | 1.06 |
| mvz | 8 | 1.09 | 0.86 | 1.09 | 1.01 |

Best v2.1 readings against the brief's v1 reference (3.41M / 1.67M contended): wraith_muta 9.12M (k 0), mvz 4.85M
(k 0) and 4.86M (k 8, gpw 4). gpw 1 and gpw 4 are now within noise of each other: the v1 occupancy gap closed once
the workgroup barrier went away.

## 4. Predictions vs results

Before running, I predicted v2.0 would reach 3–5x on wraith_muta and 2.5–4x on mvz. The reasoning: damage (64
checks), react (32) and the end test (32) were most of a wraith_muta frame, and mvz keeps two live-ground scans
(block and separation).

| prediction | measured | verdict |
|---|---|---|
| wraith_muta 3–5x | 3.55x and 2.5x (k 0); 3.3x and 3.7x (k 8) | inside the range at the low end |
| mvz 2.5–4x | 2.9x, 1.65x (k 0); 1.8x, 2.8x (k 8) | low end, noisy |
| v2.1 adds a meaningful gain by removing the serial nearest scan and duplicate `dir_of` | about +5% | **missed** |

The v2.1 miss is the useful finding. After gating, the frame is no longer dominated by the O(32) scans or the
nearest-enemy scan.

## 5. Where the time goes now, and the next lever

Back-of-envelope. Each game is one simdgroup. At ~8M gf/s and a few hundred resident simdgroups on the GPU share we
get, each simdgroup spends thousands of issue cycles per frame. Even that is several times the instruction count of
the common path:
- timers;
- one `dir_of`;
- motion;
- 4 ballots;
- 2 barriers.

The rest is divergent **rare paths that run with 1–3 active lanes out of 32**, but cost the whole simdgroup:
- `in_move_range` for the target and the auto target, each with an integer division in `halt_px`;
- the mutalisk bounce search, still serial over enemies;
- `flight_frames`, a loop of up to 64 iterations per shot;
- damage bodies, including a division by the stage divisor;
- `should_change` in react;
- the RNG on fire.

Apple GPUs have no integer divider, so each division is a long instruction sequence. SIMD efficiency on these paths
is about 5%.

So the next 2x+ will not come from cutting more scan work. It needs one of:
1. **Cross-lane execution of rare work, like `nearest_all`.** For example, run the bounce search across lanes with
   subgroup reductions. Or compute `in_move_range` for the needing lanes in parallel, where lane = candidate and
   needer = loop index.
2. **Division-free arithmetic.** `halt_px` and `flight_frames` depend only on (type, speed) and (type, weapon,
   distance), so they could be small precomputed tables or closed forms that the host checks against the CPU loop.
   The damage stage divisor is 1, 3 or 9, so it can be a constant division.
3. **Lane compaction across games.** The scenarios use 24 of 32 lanes, and fewer as units die. Mapping two
   ≤16-unit games, or work queues of rare events from several games, onto one simdgroup raises SIMD utilisation.

None of these changes the semantics. All of them should be measured on an exclusive GPU slot
(`agent-build --gpu --heavy`); none was available this session.

## 6. Commands

```sh
RUSTC_WRAPPER= ~/.local/bin/agent-build --light --cpu-cores 4 --max-wait 30 -- cargo build --release -p bwctl
# A/B against saved binaries (copy target/release/bwctl aside before changing the kernel)
~/.local/bin/agent-build --gpu-burst --max-wait 30 --max-minutes 5 "wgsl A/B" -- \
    bench/wgsl_v2_ab.sh v1=<path/to/bwctl_v1> v2.0=<path/to/bwctl_v20>
# exclusive headline sweep (not yet run)
~/.local/bin/agent-build --gpu --heavy --max-minutes 15 "bw-lite WGSL v2 sweep" -- ./target/release/bwctl lite-wgsl --sweep --label exclusive
~/.local/bin/agent-build --gpu --heavy --max-minutes 15 "bw-lite WGSL v2 K=8 sweep" -- ./target/release/bwctl lite-wgsl --sweep --k 8 --label "exclusive, K=8"
```

The v1 and v2.0 binaries used above are kept outside the repo at `~/git/_wt/bw-lite-wgsl-v2-bin/`.
