#!/usr/bin/env python3
"""Fit the engine's ledger weights (docs/m1/truncate.md, "Style, then cut").

  ledger_fit.py gen <dir>            write the generated page shapes into <dir>
  ledger_fit.py fit <meas>...        upper-bound fits and leave-one-out misses

<meas>: per page, a `heap-cap-page <page> --page-heap-mb 1000 --cap-mb 200 --total-cap-mb 220`
line (wasm32-wasip1, no cut) and its `measure parse-stats <page>` line prefixed with
"stats ". Pages of 20 k nodes or more are skipped (the node limit stops them), and pages named
held-* are reported but not fitted. Needs numpy and scipy.
"""
import os
import sys

MB = 1048576
FIXED = 2 * MB  # UA sheet, Stylo globals, raster scratch: outside Limits::page_heap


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
    # Styled shapes for the layout bound: hidden subtrees, generated content, numbered
    # markers, CSS tables.
    hidden = "".join(f"<div class=h><p id=h{i} title='hidden row {i}'>{line * 3}<b>x</b>"
                     f"<a href='#{i}'>y</a></p></div>" for i in range(1500))
    for n in (500, 1000):
        w(f"gen-hidden-{n}", "<!doctype html><title>t</title><style>.h{display:none}</style><body>"
          + hidden + "".join(f"<p>Visible {i}: {line}</p>" for i in range(n)))
    for n in (1000, 2000):
        w(f"gen-pseudo-{n}", "<!doctype html><title>t</title>"
          "<style>p::before{content:'> '}p::after{content:' <'}</style><body>"
          + "".join(f"<p>row {i}</p>" for i in range(n)))
        w(f"gen-ol-{n}", body + "<ol>" + "".join(f"<li>item {i}</li>" for i in range(n)) + "</ol>")
        w(f"gen-csstable-{n}", "<!doctype html><title>t</title>"
          "<style>.r{display:table-row}.c{display:table-cell}body{display:table}</style><body>"
          + "".join(f"<div class=r><span class=c>{i}</span><span class=c>b</span></div>"
                    for i in range(n)))
    for rules, paras in ((2000, 500), (4000, 1000), (6000, 200)):
        css = "".join(f".c{i} p, .c{i} > span:hover {{ color: #{i % 4096:03x}; "
                      f"margin: {i % 7}px {i % 5}px; border-left: 1px solid #{i * 7 % 4096:03x} }}\n"
                      for i in range(rules))
        w(f"gen-css-{rules}-{paras}", f"<!doctype html><title>t</title><style>{css}</style><body>" +
          "".join(f"<div class=c{i % rules}><p>Paragraph {i} with <span>some</span> text.</p></div>"
                  for i in range(paras)))


def rows(paths):
    pages = {}
    for path in paths:
        for line in open(path, encoding="utf-8", errors="replace"):
            kv = dict(t.split("=", 1) for t in line.split() if "=" in t)
            if "page" in kv:
                key = "s_" if line.startswith("stats ") else ""
                pages.setdefault(kv["page"], {}).update({key + k: v for k, v in kv.items()})
    out = []
    for page, d in sorted(pages.items()):
        if "engine_peak" not in d or "s_nodes" not in d or int(d["s_nodes"]) >= 20000:
            continue
        g = lambda k: float(d[k])
        rules = g("s_style_rules") + g("s_css_rules")
        out.append(dict(
            page=page,
            # The page once styled (src/cost/estimate.rs, PageCounts), images (4 B per pixel, exact) off.
            layout=([1, g("c_hidden"), g("c_inline"), g("c_boxes"), g("c_pseudos"),
                     g("c_ws_text_nodes"), g("c_text"), g("c_long_text"), rules],
                    g("engine_peak") - 4 * g("s_img_px")),
            # The parsed and styled tree, before layout, from the parser's counts: the
            # style-phase peak with the held (encoded) images off.
            style=([1, g("s_nodes"), g("s_text_bytes"), rules],
                   g("styled_peak") - g("s_img_bytes")),
        ))
    return out


RULE = 790  # B per CSS rule, src/cost/estimate.rs RULE_COST
LAYOUT = ["fixed", "hidden", "inline", "box", "pseudo", "ws text node", "text", "long text", "rule"]
STYLE = ["fixed", "node", "text", "rule"]


def fit(paths):
    import numpy as np
    from scipy.optimize import linprog

    data = rows(paths)
    fitted = [r for r in data if not r["page"].startswith("held-")]

    def solver(key):
        # Every page at or under the bound.
        bounds = [(FIXED, FIXED)] + [(0, None)] * (len(LAYOUT if key == "layout" else STYLE) - 1)
        if key == "style":
            # The rule weight is the layout bound's (src/cost/estimate.rs charges one RULE_COST); few
            # pages vary in rules, and left free it took 4.3 KB per rule.
            bounds[-1] = (RULE, RULE)

        def solve(a, y):
            # Layout: over-prediction is minimised on pages of 5-13 MB, where pages are cut, the
            # rest weigh 1 %. Style: on every page alike; weighted like the layout bound it put
            # 78 B on each text byte, and text pages were cut by the parse at half their room.
            wt = np.ones(len(y))
            if key == "layout":
                wt = np.where((y > 5 * MB) & (y < 13 * MB), 1.0, 0.01)
            return linprog((a * wt[:, None]).sum(0), A_ub=-a, b_ub=-y, bounds=bounds,
                           method="highs").x
        return solve

    for key, names in (("layout", LAYOUT), ("style", STYLE)):
        solve = solver(key)
        a = np.array([r[key][0] for r in fitted])
        y = np.array([r[key][1] for r in fitted])
        w = solve(a, y)
        print(f"{key} bound, {len(fitted)} pages: " +
              ", ".join(f"{n} {v:.1f}" for n, v in zip(names, w)))
        misses = []
        for i in range(len(fitted)):
            m = np.ones(len(fitted), bool)
            m[i] = False
            misses.append(((a[i] @ solve(a[m], y[m]) - y[i]) / MB, fitted[i]["page"]))
        for miss, page in sorted(misses)[:5]:
            print(f"  leave-one-out {page}: {miss:+.2f} MB")
        for r in data:
            if r["page"].startswith(("held-", "wikipedia-", "fit-wikipedia")) and key == "layout":
                x, yy = np.array(r[key][0]), r[key][1]
                print(f"  {r['page']}: {yy / MB:.2f} MB, bound {(x @ w - yy) / MB:+.2f}")


if __name__ == "__main__":
    {"gen": lambda: gen(sys.argv[2]), "fit": lambda: fit(sys.argv[2:])}[sys.argv[1]]()
