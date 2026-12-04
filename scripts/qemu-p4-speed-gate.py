#!/usr/bin/env python3
"""Check the P4 speed suite's instruction counts against the committed baseline.

The firmware built with the `speed` feature prints one `speed: page=<name> <key>=<value> ...`
line per corpus page under QEMU `-icount shift=0`, where a guest microsecond is 1000
instructions (docs/m1/p4-speed-estimate.md). This prints a Markdown table (instructions and
the time they would take at 400 MHz, IPC 1.0-0.5: an estimate, H1 on hardware decides) and
fails if a timed step (`*_us`) of a page rose by more than --max-rise over the baseline and by
more than --floor-us, or if a page, a step or the `speed: done` line is missing. Pages in
PAGE_MAX_RISE have their own limit instead of --max-rise.

  qemu-p4-speed-gate.py BASELINE SERIAL_LOG            check
  qemu-p4-speed-gate.py BASELINE SERIAL_LOG --write    replace the baseline with the log's counts
"""

import argparse
import re
import sys
import tomllib

MHZ = 400
# Pages gated tighter than --max-rise. js-reload: lazy bodies read again from a store after an
# eviction (crates/embedded-browser-js/src/bench/reload.rs), the 5 % rule of
# docs/js/code-to-store.md for changes to what a body's record holds.
PAGE_MAX_RISE = {"js-reload": 0.05}
IPC = (1.0, 0.5)
HEADER = """\
# P4 speed baseline (docs/m1/p4-speed-estimate.md): guest microseconds of the `speed` suite under
# QEMU -icount shift=0, so 1 = 1000 instructions. Checked by scripts/qemu-p4-speed-gate.py in CI
# (cross-p4). Regenerate with --write from a run's serial.log when a change is meant to cost more.
"""


def parse_log(path):
    pages, done, failed = {}, False, []
    with open(path, encoding="utf-8", errors="replace") as f:
        for raw in f:
            line = raw.strip()
            if line == "speed: done":
                done = True
            m = re.match(r"^speed: page=(\S+)(.*)$", line)
            if not m:
                continue
            name, rest = m.group(1), m.group(2)
            if " FAIL " in f"{rest} ":
                failed.append(f"{name}:{rest}")
                continue
            pages[name] = {k: int(v) for k, v in re.findall(r"(\w+)=(\d+)", rest)}
    return pages, done, failed


def ms(us, ipc):
    # us of guest time = thousands of instructions; at MHZ and this IPC.
    return us * 1000 / (MHZ * 1e6 * ipc) * 1000


def fmt_time(us):
    lo, hi = ms(us, IPC[0]), ms(us, IPC[1])
    if hi >= 1000:
        return f"{lo / 1000:.2f}-{hi / 1000:.2f} s"
    return f"{lo:.1f}-{hi:.1f} ms" if hi < 10 else f"{lo:.0f}-{hi:.0f} ms"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("baseline")
    ap.add_argument("log")
    ap.add_argument("--write", action="store_true")
    ap.add_argument("--max-rise", type=float, default=0.15)
    ap.add_argument("--floor-us", type=int, default=500)
    a = ap.parse_args()

    pages, done, failed = parse_log(a.log)
    errors = [f"FAIL line: {f}" for f in failed]
    if not done:
        errors.append("no 'speed: done' line")

    if a.write:
        if errors or not pages:
            sys.exit("not writing a baseline: " + "; ".join(errors or ["no speed lines"]))
        with open(a.baseline, "w", encoding="utf-8", newline="\n") as f:
            f.write(HEADER)
            for name, fields in pages.items():
                f.write(f"\n[{name}]\n")
                for k, v in fields.items():
                    f.write(f"{k} = {v}\n")
        print(f"wrote {a.baseline}: {len(pages)} pages")
        return

    with open(a.baseline, "rb") as f:
        base = tomllib.load(f)

    print("| page | step | instructions | baseline | change | at 400 MHz, IPC 1.0-0.5 |")
    print("|---|---|---|---|---|---|")
    for name, want in base.items():
        got = pages.get(name)
        if got is None:
            errors.append(f"{name}: no speed line")
            continue
        for k, b in want.items():
            if not k.endswith("_us"):
                continue
            v = got.get(k)
            if v is None:
                errors.append(f"{name}: no {k}")
                continue
            change = (v - b) / b if b else 0.0
            flag = ""
            if v > b * (1 + PAGE_MAX_RISE.get(name, a.max_rise)) and v - b > a.floor_us:
                errors.append(f"{name} {k}: {v} over baseline {b} ({change:+.0%})")
                flag = " **over**"
            print(
                f"| {name} | {k[:-3]} | {v / 1000:.1f} M | {b / 1000:.1f} M | "
                f"{change:+.1%}{flag} | {fmt_time(v)} |"
            )
    print()
    print("Estimate only: QEMU instruction counts at an assumed IPC; H1 on a real P4 decides.")
    if errors:
        print()
        for e in errors:
            print(f"- {e}")
        sys.exit(1)


if __name__ == "__main__":
    main()
