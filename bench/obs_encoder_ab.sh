#!/bin/bash
# Run in one agent-build --gpu-burst. Pass the absolute path to the saved v1 bwctl.
set -euo pipefail
cd "$(dirname "$0")/.."
old=$1
new=./target/release/bwctl
log=${2:-$(mktemp "${TMPDIR:-/tmp}/obs_encoder_ab.XXXXXX")}
: > "$log"

run() {
    local name=$1 binary=$2 batches=$3
    shift 3
    echo "=== $name $batches ===" >> "$log"
    if ! "$binary" abi-bench --batch "$batches" --reps 20 --label "contended: gpu-burst" "$@" >> "$log" 2>&1; then
        tail -6 "$log" >&2
        echo "Raw samples: $log" >&2
        return 1
    fi
}
run v1 "$old" 1024,4096
run v2 "$new" 1024,4096 --density-sweep
run v1 "$old" 4096,1024
run v2 "$new" 4096,1024 --density-sweep
run v1 "$old" 1024,4096
run v2 "$new" 1024,4096 --density-sweep
run v1 "$old" 4096,1024

awk '
    /^adapter / && !adapter++ { print }
    /^CPU\/GPU parity/ && !seen[$0]++ { print }
    /^batch / || /^(dense|compact)-[24]k batch / {
        old = $1 == "batch"
        name = old ? "dense-v1" : $1
        batch = old ? $2 : $3
        key = name SUBSEP batch
        for (i = 2; i <= NF; i++)
            if ($i == "ns/decision,") ns[key, ++n[key]] = $(i-1)
    }
    END {
        variants = split("dense-v1 dense-2k dense-4k compact-2k compact-4k", names)
        for (b = 1024; b <= 4096; b *= 4)
            for (v = 1; v <= variants; v++) {
                key = names[v] SUBSEP b
                if (!n[key]) exit 1
                for (i = 1; i <= n[key]; i++)
                    for (j = i + 1; j <= n[key]; j++)
                        if (ns[key, j] < ns[key, i]) {
                            tmp = ns[key, i]; ns[key, i] = ns[key, j]; ns[key, j] = tmp
                        }
                mid = int((n[key] + 1) / 2)
                median = (ns[key, mid] + ns[key, int(n[key] / 2) + 1]) / 2
                bytes = v <= 3 ? 91536 : 64400
                printf "%s %d: %.1f ns/decision, %.2f GB/s (median of %d)\n", names[v], b, median, bytes / median, n[key]
            }
    }
' "$log"
echo "Raw samples: $log"
