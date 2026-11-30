#!/usr/bin/env python3
"""Fit the engine's ledger weights (docs/m1/truncate.md, "Refit and navigation").

  ledger_fit.py gen <dir>             write the generated page shapes into <dir>
  ledger_fit.py fit <stats> <meas>    upper-bound fit and leave-one-out misses

<stats>: `measure parse-stats` lines; <meas>: `heap-cap-page <page> --page-heap-mb 1000`
lines (wasm32-wasip1, no stop). Pages of 20 k nodes or more are skipped (the node limit
stops them). Needs numpy and scipy.
"""
import os
import sys

FEATS = ["nodes", "boxes", "text_bytes", "rules", "long_text_bytes", "img_px"]
FIXED = {"img_px": 4.0}  # decoded RGBA8, exact
MB = 1048576


def gen(out):
    os.makedirs(out, exist_ok=True)
    body = "<!doctype html><title>t</title><body>"
    blockify = "<!doctype html><title>t</title><style>span,a{display:block}</style><body>"

    def w(name, html):
        with open(os.path.join(out, name + ".html"), "w", encoding="utf-8", newline="") as f:
            f.write(html)

    for n in (2000, 4000, 6000):
        w(f"gen-p-short-{n}", body + "".join(f"<p>paragraph {i}</p>" for i in range(n)))
        w(f"gen-li-{n}", body + "<ul>" + "".join(f"<li>item {i}</li>" for i in range(n)) + "</ul>")
        w(f"gen-div-{n}", body + "".join(f"<div>row {i}</div>" for i in range(n)))
    for n in (2000, 4000):
        w(f"gen-spanblock-{n}", blockify + "".join(f"<span>row {i}</span>" for i in range(n)))
        w(f"gen-ablock-{n}", blockify + "".join(f"<a href='#{i}'>link {i}</a>" for i in range(n)))
        w(f"gen-custom-{n}", body + "".join(f"<x-row>row {i}</x-row>" for i in range(n)))
        w(f"gen-center-{n}", body + "".join(f"<center>row {i}</center>" for i in range(n)))
        w(f"gen-pdense-{2 * n}", body + "<p>x" * (2 * n))
    for n in (1000, 2000, 3000):
        w(f"gen-td-{n}", body + "<table>" + "".join(
            f"<tr><td>{i}</td><td>cell b</td><td>cell c</td></tr>" for i in range(n)) + "</table>")
        w(f"gen-p-mid-{n}", body + "".join(
            f"<p>Paragraph {i}: a sentence of moderate length that wraps once maybe.</p>"
            for i in range(n)))
        w(f"gen-h-{n}", body + "".join(
            f"<h3>Heading {i}</h3><p>Text <a href='#{i}'>link</a> and <b>bold</b>.</p>"
            for i in range(n)))
        w(f"gen-nested-{n}", body + "".join(
            f"<div><div><div><span>x{i}</span></div></div></div>" for i in range(n)))
    for n in (1000, 2000):
        w(f"gen-form-{n}", body + "<form>" + "".join(
            f"<fieldset><label>f{i}</label><input value='v{i}'><button>b</button></fieldset>"
            for i in range(n)) + "</form>")
        w(f"gen-details-{n}", body + "".join(
            f"<details open><summary>s{i}</summary>body {i}</details>" for i in range(n)))
    for n in (250, 500):
        w(f"gen-tddense-{n}", body + "<table>" + ("<tr>" + "<td>x" * 10) * n + "</table>")
    for n in (100, 200, 300, 500):
        w(f"gen-span-{n}", body + "".join(
            "<p>" + " ".join(f"<span>w{j}</span>" for j in range(12)) + "</p>" for _ in range(n)))
    log = "".join(f"{i:06} INFO worker-{i % 16} request handled in {i % 97} ms\n"
                  for i in range(4000))
    for kb in range(16, 136, 8):
        w(f"gen-pre-{kb}k", body + "<pre>" + log[: kb * 1024] + "</pre>")
    line = "The quick brown fox jumps over the lazy dog while the farmer waves from the field. "
    prose = line * 160
    for kb, counts in ((1, (100, 200, 400)), (4, (25, 50, 100)), (12, (8, 16, 32))):
        for c in counts:
            w(f"gen-prose-{kb}k-{c}", body + f"<p>{prose[: kb * 1024]}</p>" * c)
    for kb, counts in ((8, (10, 20, 40)), (15, (6, 12, 24))):
        for c in counts:
            w(f"gen-pres-{kb}k-{c}", body + f"<pre>{log[: kb * 1024]}</pre>" * c)
    layouts = {
        "cell": "a{display:table-cell}",
        "flex": "body{display:flex;flex-wrap:wrap}a{flex:1 1 200px}",
        "iblock": "a{display:inline-block;width:90px}",
        "grid": "body{display:grid;grid-template-columns:repeat(8,1fr)}",
    }
    for name, css in layouts.items():
        for n in (2000, 4000):
            w(f"gen-{name}-{n}", f"<!doctype html><title>t</title><style>{css}</style><body>" +
              "".join(f"<a href='#{i}'>link {i}</a>" for i in range(n)))
    for rules, paras in ((2000, 500), (4000, 1000), (6000, 200)):
        css = "".join(f".c{i} p, .c{i} > span:hover {{ color: #{i % 4096:03x}; "
                      f"margin: {i % 7}px {i % 5}px; border-left: 1px solid #{i * 7 % 4096:03x} }}\n"
                      for i in range(rules))
        w(f"gen-css-{rules}-{paras}", f"<!doctype html><title>t</title><style>{css}</style><body>" +
          "".join(f"<div class=c{i % rules}><p>Paragraph {i} with <span>some</span> text.</p></div>"
                  for i in range(paras)))


def fields(path):
    rows = {}
    for line in open(path, encoding="utf-8"):
        kv = dict(t.split("=", 1) for t in line.split() if "=" in t)
        if "page" in kv:
            rows[kv["page"]] = kv
    return rows


def fit(stats_path, meas_path):
    import numpy as np
    from scipy.optimize import linprog

    stats, meas = fields(stats_path), fields(meas_path)
    rows = []
    for page, m in meas.items():
        s = stats.get(page)
        if not s or "engine_peak" not in m or int(s["nodes"]) >= 20000:
            continue
        s = dict(s, rules=int(s["style_rules"]) + int(s["css_rules"]))
        rows.append((page, [1.0] + [float(s[f]) for f in FEATS], float(m["engine_peak"])))
    names = [r[0] for r in rows]
    a = np.array([r[1] for r in rows])
    y = np.array([r[2] for r in rows])
    bounds = [(0, None)] + [(FIXED[f], FIXED[f]) if f in FIXED else (0, None) for f in FEATS]

    def solve(mask):
        # Minimise the summed over-prediction with every page at or under the bound.
        return linprog(a[mask].sum(0), A_ub=-a[mask], b_ub=-y[mask], bounds=bounds,
                       method="highs").x

    w = solve(np.ones(len(rows), bool))
    print(f"{len(rows)} pages; fixed {w[0] / MB:.2f} MB, " +
          ", ".join(f"{f} {v:.1f}" for f, v in zip(FEATS, w[1:])))
    misses = []
    for i in range(len(rows)):
        mask = np.ones(len(rows), bool)
        mask[i] = False
        misses.append(((a[i] @ solve(mask) - y[i]) / MB, names[i]))
    for miss, page in sorted(misses)[:6]:
        print(f"leave-one-out {page}: {miss:+.2f} MB")


if __name__ == "__main__":
    {"gen": lambda: gen(sys.argv[2]), "fit": lambda: fit(sys.argv[2], sys.argv[3])}[sys.argv[1]]()
