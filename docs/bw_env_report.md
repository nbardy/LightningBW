# LightningBW Phase 1 verification

## Destination parity

`bwctl parity-protoss --seeds 6` matched **18 of 18 active games** on Apple M4. Rust recorded the delivered commands and C++ OpenBW replayed them. Each of the 234,250 BWT1 records, including frame zero for every game, matched in all 12 words. Both players dealt damage in every game. The release Rust run advanced 234,232 game frames at **13,528.7 gf/s**, including command recording and trace hashing.

| Matchup | Games matched | Game frames | Records matched |
| --- | ---: | ---: | ---: |
| PvP | 6/6 | 93,220 | 93,226 |
| PvT | 6/6 | 84,239 | 84,245 |
| PvZ | 6/6 | 56,773 | 56,779 |

The first run matched 15/18 games. At frames 11,493 (PvP seed 5), 10,141 (PvT seed 1), and 13,104 (PvT seed 3), Rust left a destroyed Pylon at the head of its power list. Rust uses a NIL predecessor for the head, while OpenBW uses a sentinel. Correcting that removal brought the Gateway and Cybernetics Core power flags and animations into parity. A regression test kills the head Pylon and checks the dependent Gateway loses power.

The existing seed-1 TvT, TvZ, and ZvZ recordings also matched across 41,792 game frames.

## Tests

`cargo test --workspace` passed **10 tests** with zero failures or skips. The seven environment tests cover DAT properties, 25-unit selection split into 12/12/1 at each latency from two through six frames, stale-generation rejection, separate termination and truncation, bit-identical snapshots and CRN forks with a pending action, fog isolation, Pylon removal, and the race policies. Mutating unseen enemy state changed **0 of 28,560 bytes** in the POV-0 `CompactObs`.

| Policy | First damage frame | Verified through frame | Minerals mined | Gas gathered |
| --- | ---: | ---: | ---: | ---: |
| Terran Bio | 7,284 | 7,284 | 2,968 | 0 |
| Zerg Ling/Hydra | 10,257 | 13,034 | 4,704 | 1,904 |
| Protoss 2-Gate Zealot/Dragoon | 7,109 | 7,140 | 2,872 | 512 |

## Python 3.12

Maturin built and installed the release arm64 wheel in a temporary uv environment with CPython 3.12.13 and NumPy 2.5.5. The 100-step smoke test checked every key, shape, dtype, and C-contiguous layout, plus an actual move, timeout flags, snapshot replay, and same-seed CRN forks. The two-game smoke loop at frame skip 1 measured **7,256.2 gf/s**.

A four-game batch with a scripted Protoss opponent and frame skip 8 advanced **32,124 game frames at 42,837.0 gf/s** through the NumPy API. All four games reached a natural ending in 1,039 decisions. Their final frames were 8,155, 7,442, 8,217, and 8,310.

## ABI details

Rows are ordered by game, then by POV in self-play. The fixed-size ABI exposes observation page zero. Scripted modes choose the opponent's race from the `opponent` setting. `fork_batch` returns an independent environment with one game per supplied seed. Ended games stay at the final frame and emit zero rewards on later steps until reset or restore.

Unit properties are read from the simulator tables. HP and shields use a 100-point reference, armor uses 5, DPS uses 50 at 24 frames/s, range uses 256 px, and speed uses 8 px/frame. Mineral and gas costs use 100, supply uses eight displayed supply, and build time uses 1,200 frames. Race IDs use the simulator's Zerg/Terran/Protoss/neutral values 0–3. Economy reward is the raw per-player potential difference and kill reward is the signed opposing material-value delta divided by 10,000. The trainer can apply discounting and shaping weights from the exported features.

`BW_DATA_DIR` can point to the directory containing `bw/` and `maps/` when Python runs outside the checkout.
