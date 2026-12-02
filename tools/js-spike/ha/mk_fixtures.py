# Route A spike (docs/js/home-assistant.md): harness fixtures for HA's own frontend, from replies
# recorded on the test instance (ws_call.py) plus the frontend's English translations and locale data.
# Usage: python -I mk_fixtures.py <hass_frontend dir> <recorded.json> <out.json>
import json, re, sys, glob, os
fe, rec, out = sys.argv[1:4]
http = [["/auth/providers", json.dumps({"providers":[{"name":"Home Assistant Local","type":"homeassistant","id":None}]}), "application/json", "GET"],
        ["/manifest.json", "{}", "application/json", "GET"]]
for p in glob.glob(os.path.join(fe, "static", "translations", "**", "en-*.json"), recursive=True) + glob.glob(os.path.join(fe, "static", "locale-data", "*", "en.json")) + glob.glob(os.path.join(fe, "static", "locale-data", "*", "add-all-tz.json")):
    rel = "/" + os.path.relpath(p, fe).replace("\\", "/")
    http.append([rel, open(p, encoding="utf-8").read(), "application/json", "GET"])
ws = [[None, '{"type":"auth_required","ha_version":"2026.11.3"}'],
      ['"type":"auth"', '{"type":"auth_ok","ha_version":"2026.11.3"}']]
for m, replies in json.load(open(rec, encoding="utf-8")):
    t = m["type"]
    pat = ('"category":"%s"' % m["category"]) if "category" in m else ('"type":"%s"' % t)
    for r in replies:
        ws.append([pat, re.sub(r'"id":\s*\d+', '"id":$ID', r, count=1)])
json.dump({"url": "http://homeassistant.local:8123/", "http": http, "ws": ws, "sse": []}, open(out, "w", encoding="utf-8"))
print(len(http), "http rows,", len(ws), "ws rows")
