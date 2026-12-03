# Observation encoder on Apple M4

| Encoder | Density scratch | Declared workgroup memory | Output per page |
|---|---:|---:|---:|
| Dense v1 | 12,288 B | 13,060 B | 47,504 B |
| Dense v2 / Compact v2, 2 KiB | 2,048 B | 2,564 B | 47,504 B / 28,560 B |
| Dense v2 / Compact v2, 4 KiB | 4,096 B | 4,612 B | 47,504 B / 28,560 B |

The default kernel reuses one packed half-plane in six passes. The 4 KiB comparison uses three full-plane passes. Both reuse density scratch for token target masks and cache the first 128 unit contributions and 256 resource contributions in per-lane registers. The minimap reduces native visibility, exploration and creep in 32-tile words, applying visibility to creep before reduction. The existing sorted-handle lookup takes at most 12 search iterations for 2,048 rows. A biased reciprocal preserves exact Q8 token rounding.

`CompactObs` drops the two static terrain planes and packs visible, explored and visible creep in three 512 B bitplanes. It cuts page size by 18,944 B (39.9%) and skips 8,192 B of static terrain reads. The caller binds the corresponding `StaticMap` once.

## Interleaved GPU timings

Medians from one contended `--gpu-burst` on Apple M4. The saved v1 release binary at `8386add` bracketed three v2 rounds. Each sample used the same resident 128-row, 160-resource fixture, one POV, one page, two warm-up dispatches and 20 timed dispatches. Effective GB/s uses 91,536 logical B/decision for Dense and 64,400 for Compact. GPU timestamps supply the latency.

| Encoder | Batch 1,024 ns/decision | Effective GB/s | Batch 4,096 ns/decision | Effective GB/s |
|---|---:|---:|---:|---:|
| Dense v1 | 4,054.4 | 22.58 | 4,984.4 | 18.36 |
| Dense v2, 2 KiB | 4,046.5 | 22.62 | 4,113.5 | 22.25 |
| Dense v2, 4 KiB | 4,556.4 | 20.09 | 4,140.6 | 22.11 |
| Compact v2, 2 KiB | 2,880.0 | 22.36 | 2,296.3 | 28.05 |
| Compact v2, 4 KiB | 2,768.5 | 23.26 | 2,575.1 | 25.01 |

The 2 KiB kernel was fastest for Dense at both batch sizes and for Compact at batch 4,096. Against Dense v1 from the same burst, the default delivered 1.21× for Dense and 2.17× for Compact at batch 4,096. The results fell short of the 2.5× target. In a second interleaved burst, direct output atomics and workgroup lists achieved 1.47× and 1.68× for Compact at batch 4,096 against that burst's v1 median. Both alternatives regressed Dense at that batch size.

A third burst compared 16-byte stores at both scratch sizes. At batch 4,096, Dense with 2 KiB vector stores reached 1.46× and Compact reached 2.13×. The default striped kernel reached 1.33× and 2.30× in that burst, and Compact reached 2.55× at batch 1,024. All variants passed parity. The default retains 2 KiB strips and scalar word stores.

## Verification

Dense v1 and both v2 layouts passed **32/32 byte-for-byte CPU/GPU pages**. Both v2 scratch sizes also passed 11 extra pages covering a rectangular map, a cell crossing a native bitplane word, padded tiles, saturated density, 2,048 entity rows and an overflow resource list. The v1 and v2 Dense CPU encoders matched across 260 additional pages spanning all 65 minimap scales. The full release workspace suite passed.

```sh
~/.local/bin/agent-build --gpu-burst --max-wait 30 --max-minutes 5 "obs-encoder-turbo A/B" -- \
  bench/obs_encoder_ab.sh "$PWD/target/release/bwctl-v1"
```
