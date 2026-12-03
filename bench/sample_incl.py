#!/usr/bin/env python3
"""Inclusive and self sample counts per function from a macOS `sample` call-tree file (dev profiling aid).
Usage: bench/sample_incl.py sample.txt [N]"""
import re, sys
from collections import defaultdict
lines = open(sys.argv[1]).read().split("Total number in stack")[0].splitlines()
N = int(sys.argv[2]) if len(sys.argv) > 2 else 60
node = re.compile(r"^([\s+!:|]*)(\d+) (.+?) \(in ([^)]+)\)")
incl, selfc, stack = defaultdict(int), defaultdict(int), []
def short(n):
    m = re.search(r"(\d+)([a-z_][a-z0-9_]*)(?:N[a-zA-Z]|E|$)", n)
    parts = re.findall(r"\d+([A-Za-z_][A-Za-z0-9_]*)", n)
    keep = [p for p in parts if not p.startswith(("Cs", "Nt", "NtN", "B"))]
    return "::".join(keep[-2:]) if keep else n[:60]
for l in lines:
    m = node.match(l)
    if not m:
        continue
    depth, cnt, name = len(m.group(1)), int(m.group(2)), short(m.group(3))
    while stack and stack[-1][0] >= depth:
        stack.pop()
    if name not in [s[1] for s in stack]:
        incl[name] += cnt
    if stack:
        selfc[stack[-1][1]] -= cnt
    selfc[name] += cnt
    stack.append((depth, name, cnt))
tot = max(incl.values())
root = [k for k in incl if "next_frame" in k]
base = incl[root[0]] if root else tot
print(f"next_frame samples {base}")
for k, v in sorted(incl.items(), key=lambda x: -x[1])[:N]:
    if v > base: continue
    print(f"{100*v/base:6.1f}% incl {100*max(selfc[k],0)/base:6.1f}% self  {k}")
