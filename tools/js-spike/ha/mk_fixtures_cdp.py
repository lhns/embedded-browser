# HA real frontend (docs/js/home-assistant-real.md): harness fixtures from the WebSocket frames
# Chrome exchanged with a TEST Home Assistant (measure.mjs writes ws-frames.json), plus the
# frontend's English translations and Intl locale data. Prints each command's reply size.
# Usage: python -I mk_fixtures_cdp.py <hass_frontend dir> <ws-frames.json> <out.json>
import json, sys, glob, os
fe, frames_file, out = sys.argv[1:4]
frames = json.load(open(frames_file, encoding="utf-8"))
http = [["/auth/providers", json.dumps({"providers": [{"name": "Home Assistant Local", "type": "homeassistant", "id": None}]}), "application/json", "GET"],
        ["/manifest.json", "{}", "application/json", "GET"]]
for p in glob.glob(os.path.join(fe, "static", "translations", "**", "en-*.json"), recursive=True) + glob.glob(os.path.join(fe, "static", "locale-data", "*", "en.json")) + glob.glob(os.path.join(fe, "static", "locale-data", "*", "add-all-tz.json")):
    rel = "/" + os.path.relpath(p, fe).replace("\\", "/")
    http.append([rel, open(p, encoding="utf-8").read(), "application/json", "GET"])
sent, replies = {}, {}
order = []
for f in frames:
    try:
        d = json.loads(f["data"])
    except ValueError:
        continue
    for m in d if isinstance(d, list) else [d]:
        if f["dir"] == "sent":
            if m.get("type") == "auth":
                continue
            i = m.pop("id", None)
            # The frontend puts `id` last, so the text before it identifies the command.
            pat = json.dumps(m, separators=(",", ":"))[1:-1]
            sent[i] = pat
            order.append(i)
        elif "id" in m:
            r = dict(m)
            r["id"] = "$ID"
            replies.setdefault(m["id"], []).append(json.dumps(r, separators=(",", ":")).replace('"id":"$ID"', '"id":$ID'))
ws = [[None, '{"type":"auth_required","ha_version":"2026.11.3"}'],
      ['"type":"auth"', '{"type":"auth_ok","ha_version":"2026.11.3"}']]
seen = set()
sizes = []
for i in order:
    pat = sent[i]
    rs = replies.get(i, [])
    sizes.append((sum(len(r) for r in rs), pat[:90], len(rs)))
    if pat in seen:
        continue
    seen.add(pat)
    for r in rs:
        ws.append([pat, r])
json.dump({"url": "http://homeassistant.local:8123/", "http": http, "ws": ws, "sse": []}, open(out, "w", encoding="utf-8"))
print(len(http), "http rows,", len(ws), "ws rows,", len(order), "commands")
for s, p, n in sorted(sizes, reverse=True)[:25]:
    print(f"{s:>8} B in {n} messages  {p}")
recv = sorted((len(f["data"]) for f in frames if f["dir"] == "recv"), reverse=True)
print("largest received frames (coalesced):", recv[:6], "total received", sum(recv))
