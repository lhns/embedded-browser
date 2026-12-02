# Harness fixtures for the lean HA build (docs/js/home-assistant-lean.md): the WebSocket rows of
# recorded fixtures (mk_fixtures.py or mk_fixtures_cdp.py output), with the HTTP rows replaced by
# the lean build's own static files (translations, English locale data, MDI icon packs), whose
# hashes differ from those of the HA install the recording came from.
# Usage: python -I mk_fixtures_lean.py <dist dir of the lean build> <recorded fixtures.json> <out.json>
import glob, json, os, sys

dist, rec, out = sys.argv[1:4]
fx = json.load(open(rec, encoding="utf-8"))
http = [h for h in fx["http"] if not h[0].startswith("/static/")]
static = os.path.join(dist, "static")
for p in sorted(glob.glob(os.path.join(static, "**", "*.json"), recursive=True)):
    rel = os.path.relpath(p, static).replace("\\", "/")
    name = os.path.basename(rel)
    # English only: the build's translations, the en locale data and the time-zone data.
    if rel.startswith("locale-data/") and name not in ("en.json", "add-all-tz.json"):
        continue
    http.append(["/static/" + rel, open(p, encoding="utf-8").read(), "application/json", "GET"])
fx["http"] = http
json.dump(fx, open(out, "w", encoding="utf-8"))
print(len(http), "http rows,", len(fx["ws"]), "ws rows")
