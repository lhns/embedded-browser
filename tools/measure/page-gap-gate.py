#!/usr/bin/env python3
"""Per-page ratio gate for the page budget (docs/js/budget-gap.md); stdlib only, run from anywhere.

  run    --wasm measure.wasm [--jobs N] [--shard i/n] [--out results.tsv]
  check  --ratios tools/measure/page-gap-ratios.tsv results.tsv...
  record --ratios tools/measure/page-gap-ratios.tsv results.tsv...   (writes the ratios file)

ratio = charged / real, from the page-gap lines of `measure page-gap <page> --page-heap-mb 64`:
real = page_live - js_heap, charged = page_charged + js_used - js_heap (both in MB).
Status, first match wins: ERR (crash, timeout, no numbers), CUT ("cut to fit"), REFUSED, ERR (an "Error" line), SKIP (a page
whose third-party script is not fetched), else ok."""

import argparse
import os
import pathlib
import re
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

ROOT = pathlib.Path(__file__).resolve().parents[2]
TOL = 0.005
TIMEOUT = 900
# Pages that need testpages/fetched/<dir> (tools/js-spike/fetch_corpus.py).
FETCHED = {"tasmota": "tasmota", "esphome-v1": "esphome-v1"}


def pages():
    """Generates the synthetic pages and returns {key: path relative to the repo root}."""
    for cmd in (["tools/measure/page-gap-shapes.py"], ["tools/measure/ledger_fit.py", "gen", "target/gap/gen"]):
        subprocess.run([sys.executable, *cmd], cwd=ROOT, check=True, stdout=subprocess.DEVNULL)
    found = sorted(pathlib.Path(ROOT / "target/gap").glob("*.html")) + sorted((ROOT / "target/gap/gen").glob("*.html"))
    found += sorted((ROOT / "testpages").glob("*.html"))
    found += sorted(d for d in (ROOT / "testpages/js").iterdir() if (d / "index.html").is_file())
    out = {}
    for p in found:
        key = p.name
        assert key not in out, f"duplicate page name {key}"
        out[key] = p.relative_to(ROOT).as_posix()
    return out


def run_one(wasm, key, rel):
    if key in FETCHED and not (ROOT / "testpages/fetched" / FETCHED[key]).is_dir():
        return key, "", "", "SKIP"
    cmd = ["node", "--no-warnings", "--stack-size=8000", "tools/measure/wasi-run.mjs", wasm, "page-gap",
           "/repo/" + rel, "--page-heap-mb", "64", "--ms", "3000"]
    try:
        r = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True, timeout=TIMEOUT, errors="replace")
        out, crashed = r.stdout + r.stderr, r.returncode != 0
    except subprocess.TimeoutExpired:
        return key, "", "", "ERR"
    v = {}
    for line in out.splitlines():
        if line.startswith("page-gap at=rest") or line.startswith("page-gap page="):
            for tok in line.split():
                k, _, val = tok.partition("=")
                v.setdefault(k, val)
    try:
        real = float(v["page_live"]) - float(v["js_heap"])
        charged = float(v["page_charged"]) + float(v["js_used"]) - float(v["js_heap"])
    except (KeyError, ValueError):
        return key, "", "", "ERR"
    # A crash wins: a refusal or a cut logged before it must not hide it. A script error after
    # a refusal (the page's own reaction to it) is the refusal's.
    if crashed or real <= 0:
        status = "ERR"
    elif "cut to fit" in out:
        status = "CUT"
    elif "refused" in out:
        status = "REFUSED"
    elif re.search(r"^Error", out, re.M):
        status = "ERR"
    else:
        status = "ok"
    return key, f"{charged / real:.3f}" if real > 0 else "", f"{real:.3f}:{charged:.3f}", status


def cmd_run(a):
    wasm = os.path.abspath(a.wasm)
    allp = list(pages().items())
    if a.shard:
        i, n = map(int, a.shard.split("/"))
        allp = [p for j, p in enumerate(allp) if j % n == i - 1]
    with ThreadPoolExecutor(a.jobs) as ex:
        rows = list(ex.map(lambda p: run_one(wasm, *p), allp))
    with open(a.out, "w") as f:
        f.write("# page\tratio\treal\tcharged\tstatus\n")
        for key, ratio, rc, status in sorted(rows):
            real, _, ch = rc.partition(":")
            f.write(f"{key}\t{ratio}\t{real}\t{ch}\t{status}\n")
    print(f"{len(rows)} pages -> {a.out}; " + ", ".join(f"{s}={sum(r[3] == s for r in rows)}" for s in ("ok", "REFUSED", "CUT", "ERR", "SKIP")))


def load(paths, cols):
    rows = {}
    for p in paths:
        for line in open(p):
            if line.strip() and not line.startswith("#"):
                f = line.rstrip("\n").split("\t")
                rows[f[0]] = dict(zip(cols, f))
    return rows


RES = ["page", "ratio", "real", "charged", "status"]
REC = ["page", "ratio", "status", "expect"]


def cmd_check(a):
    rec = load([a.ratios], REC)
    res = load(a.results, RES)
    fails, improved, skipped = [], [], []
    for page, r in sorted(rec.items()):
        got = res.get(page)
        if got is None:
            fails.append((page, r["ratio"], "-", "missing from the results"))
            continue
        st, ratio = got["status"], got["ratio"]
        if st == "SKIP":
            skipped.append(page)
            continue
        if st != r["status"] and st in ("ERR", "REFUSED", "CUT"):
            fails.append((page, r["ratio"], ratio or "-", f"status {st}, recorded {r['status']}"))
            continue
        if not ratio:
            fails.append((page, r["ratio"], "-", "no ratio"))
            continue
        floor = min(1.0, float(r["ratio"])) - TOL
        if float(ratio) < floor:
            fails.append((page, r["ratio"], ratio, f"ratio below {floor:.3f}"))
        elif r["expect"] == "under" and float(ratio) >= 1.0:
            improved.append((page, r["ratio"], ratio))
    for page in sorted(set(res) - set(rec)):
        fails.append((page, "-", res[page]["ratio"] or "-", "not recorded (run `record`)"))
    print(f"checked {len(rec) - len(skipped)} pages, {len(skipped)} skipped (scripts not fetched)")
    if improved:
        print("\nwarning: expected under-counts now at or above 1.00 (set expect=ok when re-recording)")
        print("| page | recorded | now |\n|---|---|---|")
        for p, x, y in improved:
            print(f"| {p} | {x} | {y} |")
    if fails:
        print("\nFAILED: page ratio below the recorded floor (or page broken)")
        print("| page | recorded | now | why |\n|---|---|---|---|")
        for f in fails:
            print("| " + " | ".join(f) + " |")
        return 1
    print("page-gap gate: ok")
    return 0


def cmd_record(a):
    res = load(a.results, RES)
    old = load([a.ratios], REC) if os.path.exists(a.ratios) else {}
    head = [l for l in open(a.ratios) if l.startswith("#")] if os.path.exists(a.ratios) else []
    with open(a.ratios, "w") as f:
        f.writelines(head)
        for page, r in sorted(res.items()):
            if r["status"] == "SKIP" and page in old:
                row = old[page]
                f.write("\t".join(row[c] for c in REC) + "\n")
            elif r["status"] == "SKIP":
                continue
            else:
                under = r["ratio"] and float(r["ratio"]) < 1.0
                f.write(f"{page}\t{r['ratio']}\t{r['status']}\t{'under' if under else 'ok'}\n")


def main():
    p = argparse.ArgumentParser()
    s = p.add_subparsers(dest="cmd", required=True)
    r = s.add_parser("run")
    r.add_argument("--wasm", required=True)
    r.add_argument("--jobs", type=int, default=os.cpu_count() or 2)
    r.add_argument("--shard")
    r.add_argument("--out", default="page-gap-results.tsv")
    for n in ("check", "record"):
        c = s.add_parser(n)
        c.add_argument("--ratios", default=str(ROOT / "tools/measure/page-gap-ratios.tsv"))
        c.add_argument("results", nargs="+")
    a = p.parse_args()
    sys.exit({"run": cmd_run, "check": cmd_check, "record": cmd_record}[a.cmd](a) or 0)


main()
