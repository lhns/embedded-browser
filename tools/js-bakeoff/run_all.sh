#!/usr/bin/env bash
# Build every probe (host) and run all cases at a device-like margin (4 MB engine budget, 6 MB cap)
# and a loose one (16 MB budget, 48 MB cap). ViperJS also on wasm32-wasip1.
set -u
P=$(cd "$(dirname "$0")" && pwd)
RUNNER=${RUNNER:?path to tools/measure/wasi-run.mjs}
mkdir -p "$P/results"
for e in quickjs boa nova viperjs; do
  (cd "$P/$e" && cargo +1.95 build --release -j2 2>&1 | grep -E "^error|Finished")
  for m in "6 4" "48 16"; do
    set -- $m
    python "$P/run_probes.py" "$P/$e/target/release/probe-$e.exe" - $1 $2 > "$P/results/$e-x86_64-budget$2-cap$1.txt" 2>&1
  done
done
(cd "$P/viperjs" && RUSTFLAGS="-C link-arg=-zstack-size=262144" cargo +1.95 build --release -j2 --target wasm32-wasip1 2>&1 | grep -E "^error|Finished")
for m in "6 4" "48 16"; do
  set -- $m
  python "$P/run_probes.py" "$P/viperjs/target/wasm32-wasip1/release/probe-viperjs.wasm" "$RUNNER" $1 $2 > "$P/results/viperjs-wasm32-budget$2-cap$1.txt" 2>&1
done
echo ALL DONE
