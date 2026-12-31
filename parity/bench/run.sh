#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
./overlay.sh
if [ ! -f bench/data/manifest.json ]; then
	go run -overlay build/gen.json ./cmd/gen -bench bench/data
fi
go test -c -overlay build/bench.json -o build/bench.test ./bench
cd bench
for _ in $(seq "${ROUNDS:-15}"); do
	${PIN:-} ../build/bench.test -test.run '^$' -test.bench "${1:-.}" -test.benchmem -test.benchtime "${BENCHTIME:-500ms}"
done | tee ../build/bench.txt
cd ..
python3 -I - build/bench.txt <<'PY'
import re, statistics, sys
rows = {}
for line in open(sys.argv[1]):
    m = re.match(r"Benchmark(\S+?)(-\d+)?\s+\d+\s+(.*)", line)
    if m:
        for value, unit in re.findall(r"([\d.]+) (\S+)", m[3]):
            rows.setdefault(m[1], {}).setdefault(unit, []).append(float(value))
print("\n| Measurement | ns/op | min ns/op | MB/s | B/op | allocs/op |\n|---|---:|---:|---:|---:|---:|")
for name, r in rows.items():
    med = lambda u: f"{statistics.median(r[u]):,.0f}" if u in r else ""
    print(f"| {name} | {med('ns/op')} | {min(r['ns/op']):,.0f} | {med('MB/s')} | {med('B/op')} | {med('allocs/op')} |")
PY
