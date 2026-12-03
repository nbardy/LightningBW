#!/usr/bin/env python3
"""Dev A/B of bwctl binaries (and optionally C++ OpenBW): N interleaved reps per config, reports max and median fps.
Usage: bench/ab_quick.py REPS "tt:1:3 wraith_muta:1:100" BIN... [cpp]
CONFIG = scenario:threads:games (games as in bench-exact / openbw_bench). `cpp` = bench/build/openbw_bench.
Wrap the whole call in `agent-build --sim`. Max-of-N is the dev metric: on a shared M4 a 1-thread run lands on a P or
an E core, and the max is the P-core number under the least contention."""
import re, statistics, subprocess, sys

reps, configs, bins = int(sys.argv[1]), sys.argv[2].split(), sys.argv[3:]
CPP = "bench/build/openbw_bench"
def cmd(b, sc, t, g):
    if b == "cpp":
        mode = ["--mode", "micro", "--scenario", sc] if sc in ("wraith_muta", "mvz") else ["--mode", "scale", "--races", sc]
        return [CPP, "--data", "data/bw", "--map", "data/maps/(2)Destination.scx", *mode, "--threads", t, "--games", g]
    return [b, "bench-exact", "--scenario", sc, "--threads", t, "--games", g]
for c in configs:
    sc, t, g = c.split(":")
    res = {b: [] for b in bins}
    chk = {}
    for _ in range(reps):
        for b in bins:
            out = subprocess.run(cmd(b, sc, t, g), capture_output=True, text=True).stdout
            m = re.search(r"agg_fps=([\d.]+)", out)
            res[b].append(float(m.group(1)) if m else 0.0)
            k = re.search(r"combined_checksum=(\w+)", out)
            gf = re.search(r"golden_final=(\S+)", out)
            chk[b] = (k.group(1) if k else "?") + (f" golden {gf.group(1)}" if gf else "")
    base = max(res[bins[0]])
    for b in bins:
        v = res[b]
        print(f"{sc:>11} T={t:<2} {b:<28} max {max(v):9.0f} med {statistics.median(v):9.0f}  x{max(v)/base:5.2f}  [{' '.join(f'{x:.0f}' for x in v)}] chk {chk[b]}")
