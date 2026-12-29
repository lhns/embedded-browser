#!/usr/bin/env python3
"""Web-API census: one load of each of 21 public sites in the simulator, and a summary.

The method is docs/js/web-apis.md ("Method"); nothing fetched or measured is committed.

Build (feature paths as in the desktop's `js` set; js-api-census is measurement only):
  cargo build --release -p embedded-browser-sim --features \
    js-lazy-functions,embedded-browser-js/js-intl,embedded-browser-js/js-shadow-dom,embedded-browser/svg-path,embedded-browser-js/js-api-census

Usage (run with `python -I`; the binary is any checkout's build):
  python -I tools/census/census.py run target/release/embedded-browser-sim tools/census/out/main [site ...]
      writes OUTDIR/<site>.out (stdout: --stats lines), .err (stderr: the page's log, then
      `exit N`), .png; sequential, 3 s between sites, 300 s kill per site; EB_API_CENSUS=1.
      tools/census/out/ is git-ignored: use one subdirectory per build (main, branch, ...).
  python -I tools/census/census.py summary OUTDIR      per-site table, then the details
  python -I tools/census/census.py compare DIR_A DIR_B per-site changes; exit 1 on regressions
      (a site missing from either directory is reported and counts as a regression; error
      strings are compared with chunk hashes, build ids and line:column numbers normalised,
      so the same error from a redeployed bundle is not a change)

Per-site load: --headless URL --js --size 1280x760, the desktop's limits (page_heap 64M,
js_heap 32M, script_ms 10000, callback_ms 3000, load_ms 60000, JS stack 4M), --log, --stats,
--wait 5000, --wait 300 (the idle step), --eval probe.js, --wait 300 (the probe runs here).
With EB_HOST_PROFILE=1 in the environment as well, the page's end prints `host-profile:` lines to
the .err file: calls and time per bound member (exclusive of nested bound calls), the 40 costliest.

Verdict ("works", all must hold):
  1. idle: after a load that finished (a `stats load` line; load_ms is 60 s) and 5 s of
     settling, the host's busy time (--stats, wall ms spent running page code) is <= 200 ms in
     BOTH Wait(300) steps (one before the probe, one with it). A page that still runs
     continuously then shows >= 300 ms (or the step never finishes). Busy pages in the
     2026-12 runs showed 20 to 50 s; settled ones 5 to 150 ms. Cheap (no long wait), but a
     page that wakes up every 10+ s looks idle.
  2. no first-party error: `js: uncaught`, `js: unhandled rejection`, `js: module ... not
     run` or `Exception in module-execute` whose script is the site's own (FIRST_PARTY host
     suffix) or inline, and not an ad/consent/analytics host (THIRD_PARTY host suffix). The
     script is the URL of the stack's top frame (own: any stack URL; for `module URL not run`
     the module URL; with neither, the error counts). Hosts are matched against URLs only,
     never against the message text. Plain console.error lines (React's hydration error 418,
     say) are not counted.
  3. the probe ran (PROBE line, readyState complete) with non-trivial content (>= 20 elements)
     and, on the React sites (REACT), React attached (any element with a __reactFiber$ /
     __reactContainer$ key).
  4. the simulator exited 0 (`exit 0`; a 300 s kill is `exit timeout`) and the document did not
     fail with HTTP 4xx/5xx. The simulator prints no HTTP status, so this is derived: the
     log has no line naming the document's own URL together with `failed`, `HTTP 4xx/5xx` or
     `status 4xx/5xx`. The element count (3) is the real backstop for an error page.
  Stub lines (`is not supported (stub)`) and `api-census: missing` lines are listed, but do
  not decide `works`: a stub is a missing feature the page tolerated. `compare` still counts a
  new error or stub line as a regression (a new missing line is only shown).
Sites drift; the verdict is mechanical, so a manual judgement (the doc's) can differ.
"""
import json
import os
import re
import subprocess
import sys
import time

# key: (url, first-party host suffixes, React site)
SITES = {
    "allbirds": ("https://www.allbirds.com/", ["allbirds.com", "cdn.shopify.com"], False),
    "alpine": ("https://alpinejs.dev/", ["alpinejs.dev"], False),
    "angular": ("https://angular.dev/", ["angular.dev"], False),
    "bbc": ("https://www.bbc.com/news", ["bbc.com", "bbc.co.uk", "bbci.co.uk"], False),
    "cnn": ("https://www.cnn.com/", ["cnn.com", "cnn.io", "turner.com"], False),
    "docsrs": ("https://docs.rs/", ["docs.rs"], False),
    "github": ("https://github.com/rust-lang/rust", ["github.com", "githubassets.com", "githubusercontent.com"], False),
    "guardian": ("https://www.theguardian.com/", ["theguardian.com", "guim.co.uk"], False),
    "hn": ("https://news.ycombinator.com/", ["ycombinator.com"], False),
    "htmx": ("https://htmx.org/", ["htmx.org"], False),
    "lit": ("https://lit.dev/", ["lit.dev"], False),
    "mdn": ("https://developer.mozilla.org/en-US/", ["mozilla.org", "mdn.dev", "mozilla.net"], False),
    "nextjs": ("https://nextjs.org/", ["nextjs.org"], True),
    "reactdev": ("https://react.dev/", ["react.dev"], True),
    "svelte": ("https://svelte.dev/", ["svelte.dev"], False),
    "tabler": ("https://preview.tabler.io/", ["tabler.io"], False),
    "tailwind": ("https://tailwindcss.com/", ["tailwindcss.com"], True),
    "verge": ("https://www.theverge.com/", ["theverge.com", "vox-cdn.com"], True),
    "vuejs": ("https://vuejs.org/", ["vuejs.org"], False),
    "wikipedia": ("https://en.wikipedia.org/wiki/Rust_(programming_language)",
                  ["wikipedia.org", "wikimedia.org"], False),
    "yr": ("https://www.yr.no/", ["yr.no"], True),
}
# Ads, consent, analytics, widgets: host suffixes. An error whose script is on one is not counted.
THIRD_PARTY = [
    "doubleclick.net", "googlesyndication.com", "googletagmanager.com", "googletagservices.com",
    "google-analytics.com", "googleadservices.com", "doubleverify.com", "adnxs.com",
    "amazon-adsystem.com", "criteo.com", "criteo.net", "taboola.com", "outbrain.com",
    "scorecardresearch.com", "chartbeat.com", "chartbeat.net", "permutive.com", "permutive.app",
    "ophan.theguardian.com", "telemetry.mozilla.org", "onetrust.com", "cookielaw.org",
    "didomi.io", "sourcepoint.com", "sp-prod.net", "consentmo.com", "usercentrics.eu",
    "trustarc.com", "quantcast.com", "consensu.org", "privacy-mgmt.com", "segment.com",
    "segment.io", "hotjar.com", "newrelic.com", "nr-data.net", "sentry.io", "datadoghq.com",
    "fullstory.com", "clarity.ms", "facebook.com", "facebook.net", "twitter.com", "linkedin.com",
    "tiktok.com", "pinterest.com", "buttons.github.io", "bitterbrains.com", "carbonads.com",
    "carbonads.net", "buysellads.com", "getredo.com", "shopifysvc.com", "klaviyo.com",
    "optimizely.com", "branch.io", "adobedtm.com", "omtrdc.net", "demdex.net", "tealium.com",
    "tiqcdn.com", "krxd.net", "moatads.com", "bounceexchange.com", "imrworldwide.com",
    "nielsen.com", "parsely.com", "piano.io", "tinypass.com", "concert.io", "bullwhip.cloud",
    "plausible.io", "usefathom.com", "mixpanel.com", "amplitude.com", "intercom.io",
    "intercomcdn.com", "zendesk.com",
]
FLAGS = ("--size 1280x760 --limit page_heap=64M --limit js_heap=32M --js-option script_ms=10000 "
         "--js-option callback_ms=3000 --js-option load_ms=60000 --js-option stack=4194304 "
         "--log --stats --wait 5000 --wait 300").split()
HERE = os.path.dirname(os.path.abspath(__file__))


def run(binary, out, only):
    os.makedirs(out, exist_ok=True)
    env = dict(os.environ, EB_API_CENSUS="1")
    probe = os.path.join(HERE, "probe.js")
    for n, key in enumerate(only or SITES):
        if n:
            time.sleep(3)
        url = SITES[key][0]
        cmd = [binary, "--headless", url, "--js", "--out", f"{key}.png"] + FLAGS + [
            "--eval", probe, "--wait", "300"]
        print(key, url, flush=True)
        with open(os.path.join(out, key + ".out"), "w") as o, open(os.path.join(out, key + ".err"), "w") as e:
            try:
                r = subprocess.run(cmd, cwd=out, env=env, stdout=o, stderr=e, timeout=300)
                e.write(f"exit {r.returncode}\n")
            except subprocess.TimeoutExpired:
                e.write("exit timeout\n")


URL = re.compile(r"https?://[^\s)\"']+")
LINE = re.compile(r"^\[\s*([\d.]+) s\] (\w+): (.*)$")


def host_of(u):
    return re.sub(r"^https?://([^/:?#]+).*", r"\1", u)


def on_host(host, suffixes):
    return any(host == x or host.endswith("." + x) for x in suffixes)


def first_party(key, msg):
    """True when the error line is the site's own (see the header). Hosts come from URLs only."""
    stack = msg.split(" (at ", 1)[1] if " (at " in msg else ""
    urls = URL.findall(stack)
    if not stack:
        m = re.match(r"js: module (https?://\S+) not run", msg)
        urls = [m.group(1)] if m else []
    if not urls or "inline script" in stack:
        return True
    if on_host(host_of(urls[0]), THIRD_PARTY):
        return False
    return any(on_host(host_of(u), SITES[key][1]) for u in urls)


HASHY = re.compile(r"[A-Za-z0-9_~]{6,}")


def norm(msg):
    """An error string without what changes per deploy: build ids, chunk hashes, line:column."""
    msg = re.sub(r"\d{8}-\d{6}-[0-9a-f]{6,}[\w.-]*", "<build>", msg)

    def tok(m, url):
        t = m.group(0)
        mixed = any(c.islower() for c in t) and any(c.isupper() for c in t)
        return "<h>" if any(c.isdigit() for c in t) and len(t) >= 8 or url and (mixed or any(c.isdigit() for c in t)) else t

    msg = re.sub(r"https?://[^\s)\"']+", lambda m: HASHY.sub(lambda t: tok(t, True), m.group(0)), msg)
    msg = re.sub(r"(?<![\w/])[A-Za-z0-9_~]{8,}(?![\w/])", lambda t: tok(t, False), msg)
    return re.sub(r":\d+(?::\d+)?\b", ":N", msg)


def short(msg):
    return re.sub(r"\s+", " ", re.sub(r"\(at .*", "", msg)).strip()[:140]


def summarize(d, key):
    err = open(os.path.join(d, key + ".err"), encoding="utf-8", errors="replace").read().splitlines()
    out = open(os.path.join(d, key + ".out"), encoding="utf-8", errors="replace").read().splitlines()
    r = {"errors": [], "stubs": [], "missing": [], "probe": None, "exit": None, "http_ok": True}
    doc = re.escape(SITES[key][0]) + r"(?=[\s\"')]|$)"
    for l in err:
        if l.startswith("exit "):
            r["exit"] = l[5:]
        m = LINE.match(l)
        if not m:
            continue
        msg = m.group(3)
        if re.search(doc + r".*(failed|HTTP [45]\d\d|status [45]\d\d)", msg):
            r["http_ok"] = False
        if "PROBE {" in msg:
            try:
                r["probe"] = json.loads(msg.split("PROBE ", 1)[1])
            except ValueError:
                pass
        elif "is not supported (stub)" in msg:
            r["stubs"].append(msg.replace("js: ", ""))
        elif "api-census: missing " in msg:
            r["missing"].append(msg.split("missing ", 1)[1].strip())
        elif re.match(r"js: (uncaught|unhandled rejection|module .* not run)", msg) or \
                "Exception in module-execute" in msg:
            if first_party(key, msg) and short(msg) not in r["errors"]:
                r["errors"].append(short(msg))
    busy = {}
    for l in out:
        m = re.match(r"stats (load|Wait\((\d+)\)|Eval).*?busy (\d+) ms", l)
        if m:
            name = "load" if m.group(1) == "load" else "eval" if m.group(1) == "Eval" else "w" + m.group(2)
            if name == "w300" and "w300" in busy:
                name = "w300probe"
            busy[name] = int(m.group(3))
    r["busy"] = busy
    r["stubs"] = sorted(set(r["stubs"]))
    r["missing"] = sorted(set(r["missing"]))
    r["idle"] = "load" in busy and max(busy.get("w300", 1e9), busy.get("w300probe", 1e9)) <= 200
    p = r["probe"]
    r["react"] = None
    if SITES[key][2]:
        r["react"] = bool(p and (p["marks"].get("__reactFiber") or p["marks"].get("__reactContainer")))
    r["works"] = bool(r["idle"] and not r["errors"] and p and p.get("ready") == "complete"
                      and p.get("els", 0) >= 20 and r["react"] is not False
                      and r["exit"] == "0" and r["http_ok"])
    return r


def load(d):
    return {k: summarize(d, k) for k in SITES if os.path.exists(os.path.join(d, k + ".err"))}


def yn(b):
    return "-" if b is None else "yes" if b else "no"


def cmd_summary(d):
    res = load(d)
    print(f"{'site':10} {'works':5} {'idle':4} {'react':5} {'err':3} {'stub':4} {'miss':4} {'els':>5} busy w5000/w300 ms")
    for k, r in res.items():
        p = r["probe"] or {}
        print(f"{k:10} {yn(r['works']):5} {yn(r['idle']):4} {yn(r['react']):5} {len(r['errors']):3} "
              f"{len(r['stubs']):4} {len(r['missing']):4} {p.get('els', '-'):>5} "
              f"{r['busy'].get('w5000', '-')}/{r['busy'].get('w300', '-')}")
    print(f"works {sum(r['works'] for r in res.values())}/{len(res)}\n")
    for k, r in res.items():
        print(f"== {k}  exit {r['exit']}  PROBE {json.dumps(r['probe'])}")
        for e in r["errors"][:5]:
            print("  error:", e)
        for s in r["stubs"]:
            print("  stub:", s)
        if r["missing"]:
            print(f"  missing ({len(r['missing'])}):", ", ".join(r["missing"][:12]) + (" ..." if len(r["missing"]) > 12 else ""))


def cmd_compare(a, b):
    ra, rb = load(a), load(b)
    bad = 0
    for k in SITES:
        if k not in ra or k not in rb:
            if k in ra or k in rb:
                print(f"{k}  REGRESSION\n  missing from {b if k in ra else a}")
                bad += 1
            continue
        x, y = ra[k], rb[k]
        lines = []
        if x["works"] != y["works"]:
            lines.append(f"works {yn(x['works'])} -> {yn(y['works'])}")
        if x["idle"] != y["idle"]:
            lines.append(f"idle {yn(x['idle'])} -> {yn(y['idle'])}")
        reg = (x["works"] and not y["works"]) or (x["idle"] and not y["idle"])
        for name, flag in (("errors", True), ("stubs", True), ("missing", False)):
            sa, sb = {norm(i) for i in x[name]}, {norm(i) for i in y[name]}
            gone, new = sorted(sa - sb), sorted(sb - sa)
            for g in gone:
                lines.append(f"  - {name[:-1] if name != 'missing' else name}: {g}")
            for n in new:
                lines.append(f"  + {name[:-1] if name != 'missing' else name}: {n}")
                reg = reg or flag
        pa, pb = (x["probe"] or {}).get("els"), (y["probe"] or {}).get("els")
        if pa != pb:
            lines.append(f"elements {pa} -> {pb}")
        if lines:
            print(f"{k}{'  REGRESSION' if reg else ''}")
            print("\n".join("  " + l if not l.startswith("  ") else l for l in lines))
        bad += reg
    print(f"works {sum(r['works'] for r in ra.values())} -> {sum(r['works'] for r in rb.values())}; regressions {bad}")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    a = sys.argv[1:]
    if len(a) >= 3 and a[0] == "run":
        run(os.path.abspath(a[1]), os.path.abspath(a[2]), a[3:])
    elif len(a) == 2 and a[0] == "summary":
        cmd_summary(a[1])
    elif len(a) == 3 and a[0] == "compare":
        cmd_compare(a[1], a[2])
    else:
        sys.exit(__doc__)
