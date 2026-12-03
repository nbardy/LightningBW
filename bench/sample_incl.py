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

# self samples by source line (sample annotates each node with file:line); BWSIM_LINES=N prints the top N
import os
if os.environ.get("BWSIM_LINES"):
    nl = re.compile(r"^([\s+!:|]*)(\d+) .*?\s(\S+\.rs:\d+)\s*$")
    rows, cnt_line = [], defaultdict(int)
    for l in lines:
        m = node.match(l)
        if not m:
            continue
        lm = re.search(r"(\S+\.rs:\d+)\s*$", l)
        rows.append((len(m.group(1)), int(m.group(2)), lm.group(1) if lm else "?"))
    for i, (d, c, ln) in enumerate(rows):
        kids, j = 0, i + 1
        while j < len(rows) and rows[j][0] > d:
            if rows[j][0] == min(r[0] for r in rows[i + 1:j + 1]):
                pass
            j += 1
        # direct children: depth == next depth level after d
        sub = [r for r in rows[i + 1:j]]
        if sub:
            dd = min(r[0] for r in sub)
            kids = sum(r[1] for r in sub if r[0] == dd)
        cnt_line[ln] += c - kids
    for ln, c in sorted(cnt_line.items(), key=lambda x: -x[1])[: int(os.environ["BWSIM_LINES"])]:
        print(f"{100*c/base:6.2f}%  {ln}")
