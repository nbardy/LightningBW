# GPU toolchain: rust-gpu -> SPIR-V -> SPIRV-Cross -> MSL -> wgpu passthrough

Status of the spike in `spikes/rustgpu` (sim/, shader/, host/). Verdict: **PASS for correctness**. The idiomatic kernel
(loop-carried locals, early `return` inside loops, zero-trip `while`) is bit-exact against the CPU for 4096 games x 1000
frames on Apple M4. Performance is NOT yet competitive (see "Performance").

## Why not naga

wgpu 30 / naga 30 translates SPIR-V to MSL itself and miscompiles loop-carried SSA phis (stale phi after the loop,
zero-trip loops running once, return-in-loop misrouted). Measured on the same SPIR-V: `sim_idiom` through naga is
**FAIL** (4096/4096 games wrong); through SPIRV-Cross it is **PASS**. So the pipeline bypasses naga: wgpu only receives
finished MSL (`Features::PASSTHROUGH_SHADERS` + `Device::create_shader_module_passthrough`, an `unsafe` fn).

## Pinned versions

| Piece | Version |
|---|---|
| cargo-gpu | 0.11.0 (`cargo install cargo-gpu --version 0.11.0 --root spikes/rustgpu/.tools`) |
| rust-gpu (`spirv-std`, `spirv-builder`) | 0.11.0 |
| Rust toolchain for shaders | nightly-2026-08-15 (cargo-gpu installs it via rustup) |
| SPIRV-Cross | Homebrew `spirv-cross` 1.4.328.1 (`brew install spirv-cross`) |
| MSL version | 3.0 (`--msl-version 30000`) |
| wgpu | 30.0.x (`features = ["spirv"]`; the host crate resolves 30.0.2) |

`cargo` must be rustup's (`~/.cargo/bin/cargo`), not Homebrew's, or `+nightly-...` fails; `build_gpu.sh` sets PATH.

## Build

```sh
cd spikes/rustgpu
RUSTC_WRAPPER= ~/.local/bin/agent-build --light --cpu-cores 4 -- ./build_gpu.sh     # SPIR-V + MSL into out/
RUSTC_WRAPPER= ~/.local/bin/agent-build --light --cpu-cores 4 -- cargo build --release -p host
```

`build_gpu.sh` does three things:

1. `cargo-gpu build --shader-crate shader --output-dir out` -> `out/shader.spv` (one module, entry points
   `sim_idiom`, `sim_bufstate`, `sim_local`).
2. `spirv-cross out/shader.spv --msl --msl-version 30000 --msl-decoration-binding --entry <ep> --stage comp --output out/<ep>.metal`
   per entry point. `--msl-decoration-binding` makes SPIR-V `binding = N` become `[[buffer(N)]]`, which equals the slot wgpu's
   Metal backend gives bind-group entry N when the layout has only buffers in one group.
3. `sed s/buffer(25)/buffer(4)/`. rust-gpu bounds-checks slices with `OpArrayLength`; SPIRV-Cross then reads byte sizes
   from `constant uint* spvBufferSizeConstants [[buffer(25)]]` (no CLI flag to move it). The host binds a 5th storage buffer
   at binding 4 holding `[size(b0), size(b1), size(b2), size(b3)]` in bytes. wgpu does not fill it for passthrough modules
   (no reflection), so the host must. Dropping bounds checks (`get_unchecked`) would remove this binding and the checks.

To embed instead of reading at runtime: `include_str!("../../out/sim_idiom.metal")` in the host.

## Host side (wgpu 30)

```rust
desc.required_features |= wgpu::Features::PASSTHROUGH_SHADERS;       // not "EXPERIMENTAL_"
desc.required_limits = adapter.limits();                              // default 128 MiB binding limit is too small
let bgl = ...explicit BindGroupLayout, 5 storage buffers...;          // layout: None cannot work: no reflection
let sm = unsafe { dev.create_shader_module_passthrough(wgpu::ShaderModuleDescriptorPassthrough {
    msl: Some(src.into()),
    entry_points: Cow::Owned(vec![wgpu::PassthroughShaderEntryPoint { name: "sim_idiom".into(), workgroup_size: (64, 1, 1) }]),
    ..Default::default() }) };                                        // Metal needs workgroup_size here
```

Run: `target/release/host <out/sim_idiom.metal|out/shader.spv> <entry> [games=4096] [frames=1000] [frames_per_dispatch] [end|each] [cpu=1]`.
`.metal` = MSL passthrough, `.spv` = naga. It compares hash/rand/live/frame/n_fold per game and unit fields 0..12 against the
CPU kernel of the same variant.

## Linux / NVIDIA (not run; API checked)

The same SPIR-V needs no SPIRV-Cross on Vulkan. `CreateShaderModuleDescriptorPassthrough` has a `spirv: Option<Cow<[u32]>>`
field (`wgpu::include_spirv_raw!` builds one); wgpu-core routes it to `hal::ShaderInput::SpirV` on `Backend::Vulkan`, and the
Vulkan adapter advertises `Features::PASSTHROUGH_SHADERS` (wgpu-hal 30.0.1 `vulkan/adapter.rs`, `vulkan/device.rs`). Bindings
come straight from the SPIR-V decorations, so the sizes buffer at binding 4 is not needed (OpArrayLength is native). Entry
name is the SPIR-V entry (`sim_idiom`). Use the explicit bind group layout as above.

## Performance (4096 games x 1000 frames, Apple M4)

**All GPU numbers were measured with another job holding the GPU (`gpu 50%, busy`), run with `--gpu-util 50`: contended.**
Treat absolute numbers as pessimistic; ratios within one run set are comparable. CPU = 4 threads.

| Path | ms/frame (4096 games) | Result |
|---|---|---|
| CPU, 4 threads | 1.09-1.17 | reference |
| MSL, idiomatic (`sim_idiom`), 1 dispatch of 1000 frames | 6.30 | PASS bit-exact |
| MSL, buffer-state (`sim_bufstate`) | 7.69 | PASS |
| naga, buffer-state | 7.63 | PASS |
| naga, idiomatic | 9.24 | FAIL (all games) |
| MSL, unit copied to registers per script (`sim_local`) | 7.90 | PASS |

Why the spike was ~6x slower than CPU (idiomatic GPU is still 5.5x slower than 4 CPU threads):

- Memory-resident loop state: costs ~20% (6.30 vs 7.69). Not the main cause.
- Dispatch structure: 1000 dispatches of 1 frame with a sync each = 8.57 ms/frame, 1000 dispatches in one command buffer =
  7.09, 10 x 100 = 6.80, 1 x 1000 = 6.29. At most ~35%. Run one dispatch for many frames per lane anyway.
- Occupancy: ms/frame is 4.9 at 256 games, 5.1 at 1024, 6.6 at 4096, then linear in games (11.4 at 8192, 20.6 at 16384, 43.4
  at 32768). So 4096 games is just past the latency-hiding point and the GPU is throughput-bound at ~1.3 us per game-frame
  for the whole chip, versus ~0.27 us for 4 CPU threads. More games per dispatch do not help.
- Not SIMD divergence: with every game seeded identically (identical control flow in all lanes, `SAME_SEED=1`) the time is
  unchanged (5.3 vs 6.0 at 4096, 23.1 vs 22.9 at 16384).
- Remaining suspect, not proven (no Metal GPU counters taken): uncoalesced memory. Each lane walks its own 24 KB unit array
  (AoS, stride 384*64 B between lanes), so every device load/store is a separate cache line per lane; the kernel is a
  chain of dependent loads (list walk, byte-code fetch, unit fields). Next experiment: SoA/interleaved unit layout, plus an
  exclusive-GPU rerun with Xcode GPU counters.

Reproduce: `spikes/rustgpu/bench.sh` and `bench2.sh` (wrap in `agent-build --gpu ...`; with exclusive GPU the `--gpu-util 50`
caveat disappears). Rows with `cpu=0` print bad-game counts that are meaningless (no CPU reference); ignore them.

## Compiling the full bw-sim with rust-gpu (December 2026 findings)

`crates/bw-shader` (entry `bw_micro`: one lane = one game, `Aosoa` words, tables from one packed `u32` blob) compiles `crates/bw-sim`
through rust-gpu 0.11.0. Source-level rejections are fixed (see `Tab`, `mem::Rec`); what remains is **link time and code size**.

What rust-gpu rejects, and what the crate does instead:

| rejection | fix in bw-sim |
|---|---|
| `&[T]` inside structs, `&[]`, `static` | all static tables are one `&[u32]` blob read through `tables::Tab` (`Row::load`) |
| array -> slice unsizing (`&arr[..n]`, `.get()`, `.swap()`) | direct indexing, const-generic array helpers |
| `Option<&mut T>` | dummy `&mut` argument |
| `saturating_*`, `[false; N]` | manual / `u8` arrays |
| recursion (a 108-function SCC) | four breakers (`iscript_execute`, `destroy_unit`, `set_unit_order_2`, `set_unit_owner`) routed through `Mem::rec_*`; GPU memories descend through `Down1..Down4` wrappers, a distinct type per level, `ErrorFlag::Depth` at the floor |

Why link time explodes: rust-gpu must inline every function whose signature is not "legal". `GameState` holds a `&mut [u32]` (a storage-buffer
pointer), so no function taking it is legal, and **the whole engine is inlined into the entry point**; every call site gets its own copy of the callee.
Measured at recursion depth 1 (4 levels = more): individual subtrees reach 320k blocks / 13.8M SPIR-V instructions (`BWINL` lines printed by the
patched inliner). rust-gpu 0.11.0 is also quadratic in several passes, patched in `spikes/rustgpu/.tools/rustc_codegen_spirv-patched`
(wired in through `~/Library/Caches/rust-gpu/codegen/0_11_0/.cargo/config.toml`, `[patch.crates-io]`; delete the cached dylib to rebuild):

| pass | upstream cost | patch |
|---|---|---|
| `block_ordering_pass` | linear block search per visited block and per emitted block | label -> index map |
| `inline_block` single-return call result rewrite | scans the whole caller per inlined call | deferred alias map, applied once per function |
| `inline_block` `rewrite_phi_sources` | scans all blocks per call | search from the call site outward |
| `inline_block` `insert_opvariables` | scans the caller's whole variable run per call | collect, insert once per function |

After these the inliner itself is fast (0.1 to 4 s per function); `mem2reg` on a 14M-instruction function takes 81 s.
Build with `crates/bw-shader/build.sh OUTDIR [rec1|rec2|rec3]` (prints `BUILD_SECONDS` and the SPIR-V size).

### Verdict: rust-gpu full-engine inlining is not viable

Recursion depth 1 (`rec1`), patched inliner, `BWINL` instrumentation, build stopped by the coordinator before the entry point finished.
Largest functions after inlining (function index in the SPIR-V module; times are the inliner and the following block-ordering/mem2reg/destructure passes):

| fn | blocks | SPIR-V instructions | inline ms | mem2reg etc. ms |
|---|---|---|---|---|
| 1777 | 319,845 | 13,774,991 | 4,159 | 81,340 |
| 1485 | 242,127 | 9,378,171 | 1,430 | 40,072 |
| 1769 | 159,278 | 6,868,995 | 1,643 | 14,124 |
| 1776 | 159,286 | 6,513,063 | 1,389 | 13,191 |
| 1755 | 159,214 | 6,511,329 | 1,909 | 15,682 |
| 1746 | 159,195 | 6,155,096 | 678 | 14,170 |
| 1981 | 119,947 | 4,403,529 | 495 | 7,355 |
| 1475 / 1459 | 111,768 | 4,138,590 | 890 / 863 | 7,937 / 6,691 |
| 1747 | 106,586 | 4,116,373 | 542 | 6,536 |
| 1620 | 62,361 | 2,316,837 | 267 | 2,080 |

The entry point contains these, so it is larger still, and each extra recursion level adds another full copy. Metal cannot be expected to compile
SPIR-V -> MSL functions of this size. Depth-vs-time was not measured past depth 1. The vendored rust-gpu patches and `crates/bw-shader` stay as
they are for reference.
