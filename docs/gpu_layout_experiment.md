# GPU layout experiment: game-major vs AoSoA-32 (lane-per-game exact engine)

Question: can the lane-per-game exact engine beat the CPU if the unit arrays are laid out AoSoA-32 (docs/gpu_engine_design.md §2)?
Baseline (docs/gpu_toolchain.md, contended 50% GPU): 6.3 ms/frame at 4096 games vs 1.1 ms/frame on 4 CPU threads.

## Prediction (written BEFORE any run of the new variants)

Facts: Unit = 16 words = 64 B; MAXU = 384 so a game is 24 KB (+64 B Game header). Cache line = 128 B (`hw.cachelinesize`).
M4 CPU: 16 MB P-cluster L2 (`hw.perflevel0.l2cachesize`). GPU L2 and SLC sizes are not queryable here (unverified; assume
GPU L2 ~ 2-4 MB, SLC ~ 8-16 MB), so 4096 games x ~13 KB live working set = ~50 MB does NOT fit on chip: every frame streams
from DRAM (~100 GB/s).

Bytes per game-frame. A unit visit reads/writes one 64 B struct (script pass touches ~9 words: next, wait, pc, x, y, vx, vy,
va/vb, hp; fold pass touches x, y, hp, next). Assume steady-state live L ~ 200 units (estimate; scored below).
Unique bytes ~ L x 64 B x (read + write-back) = ~26 KB per game-frame. Lines moved ~ L x 128 B x 2 = ~51 KB if the
neighbour unit in the 128 B line is dead (half of each line wasted).

Cache lines per simdgroup access (32 lanes, one field load):
- Game-major: lane l reads game l's slot s_l. Lanes are 24 KB apart: 32 distinct lines per instruction, but all fields of
  that unit sit in the same 64 B (one line), so the unit's ~9 fields are 1 miss + 8 L1 hits per lane. 32 line fills per unit visit (per simdgroup).
- AoSoA-32, lanes at the SAME slot: 1 line (128 B = 32 lanes x 4 B) per access. 9 fields = 9 lines per unit visit
  (per simdgroup) vs 32 in game-major, and every byte of every line is used: 3.5x fewer line fills, 100% use of each line.
- AoSoA-32, lanes at DIFFERENT slots (the general case once free lists diverge): each lane hits its own line for each field, 4 B
  used of 128 B: 32 lines per access x 9 fields = 288 line fills per unit visit, 9x worse than game-major and 32x worse
  in bytes used. AoSoA only wins while the 32 games of a tile stay slot-aligned.

How fast do tiles de-align? Same scenario, only RNG differs: spawn (2%/iter), die (1%/iter) and hp loss fire at different units
in different lanes within a few frames, so free lists and list order diverge. Slot alignment is lost within ~10-30 frames. Over a
256-frame run I predict tile-aligned access for < 10% of the time.

Predicted ms/frame (4096 games; "DRAM floor" = 4096 x 51 KB / 100 GB/s = 2.1 ms; unique-byte floor 1.0 ms):
| variant | prediction |
|---|---|
| game-major (spike, re-measured exclusive) | 3-6 ms (latency/transaction bound, not bandwidth: 107 MB/frame would be 1 ms) |
| AoSoA-32, random scenario per game | 8-20 ms (slower than game-major: 9 field-lines per unit, 4/128 B used) |
| AoSoA-32, tile-shared scenario | 4-10 ms (starts near the 1-2 ms floor, decays to the random case in a few frames) |
| CPU 4 threads | 1.1 ms; 10 threads ~0.5 ms |
Expected scaling: flat until ~1-4k games, then linear; ratio at best GPU/CPU(10 threads) > 3x, i.e. GPU loses.
Reason even perfect coalescing only ties the CPU: the unique-byte floor (1.0 ms at 4096 games = 0.25 us/game-frame) is already
equal to the 4-thread CPU cost (0.27 us), because the CPU runs this working set out of its 16 MB L2 + SLC with low latency,
and the GPU's whole-chip DRAM bandwidth is the same 100 GB/s. ALU is not the bound: ~200 units x ~17 ops x ~30 inst = 100k
lane-inst per game-frame x 4096 = 0.4 G lane-inst against ~1.9 T/s peak = 0.2 ms.
