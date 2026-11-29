"""Run every probe case of one engine probe in its own process; print a result table.
Usage: python run_probes.py <exe or .wasm> <wasi-run.mjs or -> <cap MB> <engine budget MB> [cases...]"""
import subprocess, sys

CASES = ["idle", "smoke", "alloc_push", "alloc_push_catch", "alloc_string", "alloc_string_catch",
         "alloc_bigarray", "alloc_arraybuffer", "loop", "loop_catch", "regex", "recurse",
         "recurse_catch", "parse_nested", "json_parse_deep", "json_stringify_deep", "props", "push_num",
         "map_grow", "repeat", "join", "concat", "bigint", "spread", "steady"]
exe = sys.argv[1]
runner, cap, budget = sys.argv[2:5]
only = sys.argv[5:] or CASES
for case in only:
    cmd = ["node", "--no-warnings", "--stack-size=900", runner, exe, case, cap, budget] if exe.endswith(".wasm") else [exe, case, cap, budget]
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, timeout=60, errors="replace")
        res = [l for l in p.stdout.splitlines() if l.startswith("RESULT")]
        err = [l for l in p.stderr.splitlines() if l.strip()]
        line = res[0][7:] if res else f"{case}: NO RESULT"
        tail = "" if p.returncode == 0 and res else f"  [exit {p.returncode & 0xffffffff:#x}] {' / '.join(err[-2:])[:300]}"
        print(f"{line}{tail}", flush=True)
    except subprocess.TimeoutExpired:
        print(f"{case}: HANG (killed after 60 s)", flush=True)
