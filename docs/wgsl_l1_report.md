# BW-lite L1 as native WGSL: report

Branch `perf/bw-lite-wgsl`. Kernel: `crates/bw-lite/gpu/lite_l1.wgsl` (loaded with `wgpu::ShaderSource::Wgsl`; no rust-gpu,
SPIRV-Cross or passthrough). Host: `crates/bwctl/src/lite_wgsl.rs` (`bwctl lite-wgsl`). Probe:
`crates/bwctl/src/gpu_probe.rs` (`bwctl gpu-probe`).

## 1. SRAM: workgroup bytes per game

What the four phases read from other lanes (checked line by line against `crates/bw-lite/src/lib.rs`):
pixel positions only (`x >> 8`, never fp8), `alive`, `owner`, `ty`, `sp`, `hd` (move range), the transient `hsrc`
(retaliation), and the hit events. `hp`, `sh`, timers, targets, pending hits, goals and repulse state are read only by
the owning lane, so they stay in registers (`var<private> u_*`).

| array | words / lane | contents |
|---|---|---|
| `s_pos` | 1 | start/end-of-frame pixel position, `x | y << 16` (signed 16-bit halves) |
| `s_apos` | 1 | post-act pixel position (input of separation) |
| `s_meta` | 1 | `alive | owner<<1 | ty<<2 | hd<<5 | (hsrc+1)<<13 | sp<<19` |
| `s_ev` | 1 | two 16-bit hit events: `(tgt+1) | w<<6 | stage<<7 | shooter ty<<9` |
| `s_done` | 1 / game | episode finished (full-episode stop test) |
| `s_stop` | 1 / workgroup | uniform stop flag |

| kernel | bytes / game |
|---|---|
| old rust-gpu `lite_l1` (`cur[32]`, `nxt[32]` of 156 B `Unit`, `evs[32][2]` of 24 B `Ev`) | **11,520** (the brief's "~6.5 KB" undercounts: `Unit` is 39 x i32) |
| new WGSL, gpw 1 (32 threads) | **520** (516 + 4 per workgroup) |
| new WGSL, gpw 2 (64 threads) | 1,036 per workgroup = **518** |
| new WGSL, gpw 4 (128 threads) | 2,068 per workgroup = **517** |

22x less workgroup memory, well under the 1.5 KB target. Even gpw 4 uses 2 KB per workgroup.

Field ranges are checked on the host before upload (`lite_wgsl::scenario`): owner in {0, 1}, type < 8, top speed < 8192
fp8 (13 bits), |pixel| < 30000.

## 2. Kernel structure

- One game = 32 lanes = one Apple simdgroup. With G games per workgroup (`--gpw 1|2|4`), the source is templated
  (`{{G}}`, `{{WG}}` = 32 G).
- **3 barriers per frame.** Each phase writes only arrays that no other lane reads in that phase:
  act (reads `s_pos`, `s_meta`; writes `s_apos`, `s_ev`) -> B1 -> sep (reads `s_apos`, `s_meta`; writes `s_pos`) -> B2 ->
  damage (reads `s_ev`; writes `s_meta`) -> B3 -> react (reads `s_pos`, `s_meta`; writes only the private `auto`).
  B2 is `workgroupUniformLoad(&s_stop)`, so the "all games in this workgroup finished" test costs no extra barrier (one
  frame of latency).
- Each damage event carries the shooter's type, so the damage phase reads only `s_ev`. That frees `s_meta` to be
  rewritten in the same phase without double buffering.
- Missed shots are not emitted. In `lane_damage` a missed event deals nothing and sets no `hsrc`, so dropping it is
  equivalent.
- Arithmetic is 32-bit only, matching Rust's release-mode semantics: i32/u32 wrap, division truncates toward zero, `>>`
  on i32 is arithmetic, and i32 `MIN / -1` returns `MIN` in WGSL, as `wrapping_div` does. The bw-lite core never used
  i64. The direction and atan tables are appended to the `Tables` storage buffer. Dynamically indexing them as WGSL
  `const` arrays would copy them into private memory.
- Game states:
  - RUN.
  - RESET: an idle iteration that loads the 32 initial units into registers and shared memory. The episode starts at
    frame 0 on the next iteration.
  - FROZEN: full-episode mode, finished.
  - OFF: batch padding.
- **Full-episode mode (`--k 0`)**: `max_frames + 1` iterations. Every game first resets, and its state is never written
  back, so repeated dispatches are idempotent.
- **K-step mode (`--k K`)**: K iterations per dispatch. The lane state is persisted field-major in `state` (35 i32 per
  lane, coalesced across lanes) plus a 4-word header per game (frame, episode, state). A finished game records its
  outcome and resets in place with seed `seed_base + game + episode * n_games`. Episode 0 has the same seed as the CPU
  reference, so K mode is parity-checked too: the host runs `ceil(2001 / K)` dispatches, then compares.
- Outputs per game: frames, survivors 0/1, and survivor hp sum (fp8; atomic add across lanes) for episode 0;
  episodes completed; frames simulated.
- Debug-only `Unit` fields (`dead_f`, `ovf`, `path`) are not simulated. No outcome depends on them.
- Pipelines are created with `ShaderRuntimeChecks::unchecked()`. Every index is in range by construction, so the
  bounds clamps would only cost ALU.

## 3. Status

| check | status |
|---|---|
| `cargo build --release -p bwctl` | **clean** (via `agent-build --light`) |
| naga 30.0.1 validation + MSL lowering, gpw 1/2/4, and both probe shaders | **pass** (`naga lite_l1_gN.wgsl out.metal`, after `{{G}}` / `{{WG}}` substitution) |
| bit-exact parity vs `lite::run_lite` (frames, surv0, surv1, survivor hp) on wraith_muta + mvz | **PASS 512/512 on both**, full-episode gpw 1 and K=8 gpw 4 |
| throughput | only a small contended run (section 5); the exclusive sweep has not run yet |

GPU availability: during this session `agent-build --status` showed the GPU budget at 100% of 100%. Two other projects
each held 50% for 60+ minutes, with 120 and 420 minute limits, and hardware was at 100% device utilisation. A
`--gpu-burst --max-wait 5` parity run got the GPU after 3m58s, still shared with those jobs (result in section 5).

## 4. Commands (ready to run, from the worktree root, after the build)

```sh
# build
RUSTC_WRAPPER= ~/.local/bin/agent-build --light --cpu-cores 4 --max-wait 30 -- cargo build --release -p bwctl

# parity + quick timing on both scenarios (full episodes, then K=8 stepping); label any shared-GPU run as contended
~/.local/bin/agent-build --gpu-burst --max-wait 30 -- ./target/release/bwctl lite-wgsl --batch 1024 --gpw 1 --reps 2 --label "contended: gpu-burst"
~/.local/bin/agent-build --gpu-burst --max-wait 30 -- ./target/release/bwctl lite-wgsl --batch 1024 --gpw 4 --k 8 --reps 100 --label "contended: gpu-burst"

# headline sweep: batch 1024/4096/16384/32768 x gpw 1/2/4, both scenarios, exclusive GPU
~/.local/bin/agent-build --gpu --heavy --max-minutes 15 "bw-lite WGSL L1 sweep" -- ./target/release/bwctl lite-wgsl --sweep --label "exclusive"
~/.local/bin/agent-build --gpu --heavy --max-minutes 15 "bw-lite WGSL L1 K=8 sweep" -- ./target/release/bwctl lite-wgsl --sweep --k 8 --label "exclusive, K=8"

# M4 memory hierarchy + workgroup-memory occupancy probe
~/.local/bin/agent-build --gpu --heavy --max-minutes 5 "gpu-probe" -- ./target/release/bwctl gpu-probe --label "exclusive"
```

Each `lite-wgsl` line prints `verify ok/512 bit-exact`, game-frames/s, the multiple of the 134k OpenBW micro baseline, the
mean episode length, and SRAM bytes per workgroup and per game. A parity failure prints the first 5 mismatching games
(CPU vs GPU frames, survivors and hp) and exits 1.

`gpu-probe` prints:
- (a) for each working set from 4 KB to 64 MB: single-chain dependent-load latency (ns) and 40,960-chain throughput
  (Gloads/s, and line GB/s at 128 B per load).
- (b) for 512 B to 16 KB of workgroup memory per 32-thread workgroup: ns per workgroup, millions of workgroups/s, and
  throughput relative to 512 B. The knee is where SRAM starts to limit occupancy.

## 5. Measured numbers

Apple M4, 2026-12-03. The burst ran while two other jobs held 50% of the GPU each, with device utilisation at 100%.
**These are contended numbers at batch 1024 only and are not the kernel's throughput.** 1024 games is about 1 K
simdgroups across 10 cores, far below saturation, and the GPU was shared. Do not compare them with an exclusive run.

| scenario | batch | gpw | k | parity | game-frames/s (contended) | mean episode |
|---|---|---|---|---|---|---|
| wraith_muta | 1024 | 1 | 0 | 512/512 | 2.58e6 | 453 fr |
| mvz | 1024 | 1 | 0 | 512/512 | 1.81e6 | 159 fr |
| wraith_muta | 1024 | 4 | 8 | 512/512 | 2.50e6 | 453 fr |
| mvz | 1024 | 4 | 8 | 512/512 | 1.54e6 | 159 fr |

Still to run, both need an exclusive GPU slot (commands in section 4):
- `lite-wgsl --sweep` and `--sweep --k 8`, for the headline numbers against the 200M-400M target;
- `gpu-probe`.
