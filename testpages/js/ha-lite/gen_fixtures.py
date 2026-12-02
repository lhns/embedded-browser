#!/usr/bin/env python3
"""Writes the HA-lite fixtures (replay format, testpages/js/README.md): synthetic entities, no
real install's data, no real tokens.

    python testpages/js/ha-lite/gen_fixtures.py

- fixtures.json: a stored dashboard (sections view: entities, button, tile, gauge, light, a
  stack, an unsupported custom card) over twelve entities; a tap on a toggle pushes a change.
- fixtures-500.json: an install of 500 entities with no stored dashboard, so the page builds
  its fallback from the entity registry and subscribes in batches of 100, one at a time.
- fixtures-too-large.json: a stored dashboard whose one reply passes 64 KB; the page says so.

It prints the size of each reply against the panel's 64 KB stream bound.
"""

import json
from pathlib import Path

HERE = Path(__file__).resolve().parent
URL = "http://homeassistant.local:8123/local/eb/index.html"
BATCH = 100  # ha-lite.js BATCH_START
BOUND = 64 * 1024
CTX = "01JCONTEXT0000000000000000"


def state(eid, i):
    d = eid.split(".")[0]
    n = eid.split(".")[1].replace("_", " ").title()
    t = 1796200000.0 + i
    if d == "light":
        on = i % 2 == 0
        a = {"min_color_temp_kelvin": 2000, "max_color_temp_kelvin": 6535, "supported_color_modes": ["color_temp", "hs"],
             "color_mode": "color_temp" if on else None, "brightness": 180 if on else None,
             "color_temp_kelvin": 3000 if on else None, "friendly_name": n, "supported_features": 40}
        s = "on" if on else "off"
    elif d == "switch":
        a, s = {"friendly_name": n}, ("on" if i % 3 == 0 else "off")
    elif d == "binary_sensor":
        a, s = {"device_class": "motion", "friendly_name": n}, "off"
    else:
        unit = ["°C", "%", "W", "kWh"][i % 4]
        dc = ["temperature", "humidity", "power", "energy"][i % 4]
        a = {"state_class": "measurement", "unit_of_measurement": unit, "device_class": dc, "friendly_name": n}
        s = str(round(10 + (i * 7.3) % 80, 1))
    return {"s": s, "a": a, "c": CTX, "lc": t, "lu": t}


def ws_auth():
    return [
        [None, '{"type":"auth_required","ha_version":"2026.11.3"}'],
        ['"type":"auth"', '{"type":"auth_ok","ha_version":"2026.11.3"}'],
    ]


def http_auth():
    flow = {"type": "form", "flow_id": "f0000000000000000000000000000001", "handler": ["homeassistant", None], "step_id": "init",
            "data_schema": [{"type": "string", "name": "username", "required": True},
                            {"type": "string", "name": "password", "required": True}], "errors": {}}
    done = {"type": "create_entry", "flow_id": flow["flow_id"], "handler": ["homeassistant", None], "result": "synthetic-code"}
    tok = {"access_token": "synthetic-access", "token_type": "Bearer", "refresh_token": "synthetic-refresh", "expires_in": 1800,
           "ha_auth_provider": "homeassistant"}
    return [  # first match wins, so the step URL comes before the flow URL
        ["/auth/login_flow/", json.dumps(done), "application/json", "POST"],
        ["/auth/login_flow", json.dumps(flow), "application/json", "POST"],
        ["/auth/token", json.dumps(tok), "application/json", "POST"],
        ["/auth/revoke", "", "text/plain", "POST"],
    ]


def result(r):
    return json.dumps({"id": "$ID", "type": "result", "success": True, "result": r}).replace('"$ID"', "$ID")


def event(payload):
    return json.dumps({"id": "$ID", "type": "event", "event": payload}).replace('"$ID"', "$ID")


def report(name, fx):
    for pat, reply in fx["ws"]:
        if len(reply) > 2000:
            print(f"{name}: {pat[:40]!r}: {len(reply)} B ({len(reply) / BOUND:.0%} of 64 KB)")


def small():
    ids = ["light.kitchen", "light.living_room", "switch.coffee", "switch.fan", "sensor.living_temperature",
           "sensor.living_humidity", "sensor.power", "binary_sensor.hall_motion", "cover.blind",
           "climate.living", "scene.evening", "fan.ceiling"]
    st = {e: state(e, i) for i, e in enumerate(ids)}
    st["sensor.living_humidity"]["s"] = "68"
    st["sensor.living_humidity"]["a"]["unit_of_measurement"] = "%"
    st["cover.blind"] = {"s": "open", "a": {"friendly_name": "Blind", "current_position": 100}, "c": CTX, "lc": 1.0, "lu": 1.0}
    st["climate.living"] = {"s": "heat", "a": {"friendly_name": "Living", "current_temperature": 20.5, "temperature": 21}, "c": CTX, "lc": 1.0, "lu": 1.0}
    st["scene.evening"] = {"s": "unknown", "a": {"friendly_name": "Evening"}, "c": CTX, "lc": 1.0, "lu": 1.0}
    st["fan.ceiling"] = {"s": "off", "a": {"friendly_name": "Ceiling fan"}, "c": CTX, "lc": 1.0, "lu": 1.0}
    dash = {"title": "Panel", "views": [
        {"title": "Home", "path": "home", "type": "sections", "sections": [
            {"type": "grid", "cards": [
                {"type": "entities", "title": "Living room", "entities": ["light.living_room", {"entity": "switch.fan", "name": "Fan"},
                                                                          "sensor.living_temperature", "cover.blind", "climate.living", "scene.evening"]},
                {"type": "button", "entity": "switch.coffee", "name": "Coffee", "tap_action": {"action": "toggle"}},
                {"type": "tile", "entity": "binary_sensor.hall_motion"},
            ]},
            {"type": "grid", "cards": [
                {"type": "gauge", "entity": "sensor.living_humidity", "min": 0, "max": 100, "severity": {"green": 0, "yellow": 60, "red": 85}},
                {"type": "light", "entity": "light.kitchen"},
                {"type": "vertical-stack", "cards": [{"type": "tile", "entity": "fan.ceiling"},
                                                     {"type": "button", "name": "All off", "tap_action": {"action": "perform-action", "perform_action": "light.turn_off", "target": {"entity_id": "all"}}}]},
                {"type": "custom:mini-graph-card", "entity": "sensor.power"},
                {"type": "button", "name": "Energy", "tap_action": {"action": "navigate", "navigation_path": "/lovelace/energy"}},
            ]},
        ]},
        {"title": "Energy", "path": "energy", "cards": [{"type": "entities", "entities": ["sensor.power"]}]},
    ]}
    # The page's message ids: 1 lovelace/config, 2 the first subscribe_entities. A call_service
    # reply also pushes the change the server would send on subscription 2.
    push = json.dumps({"id": 2, "type": "event", "event": {"c": {"light.kitchen": {"+": {"s": "off", "a": {"brightness": None}, "lc": 1796300000.0}}}}})
    return {
        "url": URL,
        "http": http_auth(),
        "ws": ws_auth() + [
            ['"type":"lovelace/config"', result(dash)],
            ['"type":"subscribe_entities"', result(None)],
            ['"type":"subscribe_entities"', event({"a": st})],
            ['"type":"unsubscribe_events"', result(None)],
            ['"type":"call_service"', push],
            ['"type":"call_service"', result({"context": {"id": CTX, "parent_id": None, "user_id": None}})],
        ],
        "sse": [],
    }


def big():
    ids = [f"{d}.e{i:03d}" for i, d in zip(range(500), ["sensor", "light", "switch", "binary_sensor", "sensor"] * 100)]
    st = {e: state(e, i) for i, e in enumerate(ids)}
    # Compact registry rows as config/entity_registry/list_for_display gives them; every tenth
    # one is a diagnostic entity, which the fallback leaves out.
    reg = {"entity_categories": {"0": "config", "1": "diagnostic"},
           "entities": [dict({"ei": e, "pl": "synthetic", "lb": [], "di": f"d{i // 5:03d}", "np": "device"}, **({"ec": 1} if i % 10 == 9 else {}))
                        for i, e in enumerate(ids)]}
    shown = sorted(r["ei"] for r in reg["entities"] if "ec" not in r)
    rows = ws_auth() + [
        ['"type":"lovelace/config"', json.dumps({"id": "$ID", "type": "result", "success": False,
                                                 "error": {"code": "config_not_found", "message": "No config found."}}).replace('"$ID"', "$ID")],
        ['"type":"config/entity_registry/list_for_display"', result(reg)],
        ['"type":"subscribe_entities"', result(None)],
    ]
    for i in range(0, len(shown), BATCH):
        part = shown[i:i + BATCH]
        rows.append([f'"entity_ids":["{part[0]}"', event({"a": {e: st[e] for e in part}})])
    fx = {"url": URL, "http": http_auth(), "ws": rows, "sse": []}
    unfiltered = len(event({"a": st}))
    print(f"500 entities: unfiltered subscribe_entities would send {unfiltered} B in one message "
          f"({unfiltered / BOUND:.0%} of 64 KB); {len(shown)} shown in {len(range(0, len(shown), BATCH))} batches")
    return fx


def too_large():
    # A stored dashboard of 12 views of 32 cards (about 175 B a card, as HA stores them): one
    # lovelace/config reply past the 64 KB bound, which cannot be split.
    def c(v, i):
        e = f"light.v{v}_c{i}"
        return {"type": "tile", "entity": e, "features": [{"type": "light-brightness"}], "tap_action": {"action": "toggle"},
                "hold_action": {"action": "more-info"}, "name": f"Lamp {v}.{i}"}
    dash = {"title": "Everything", "views": [{"title": f"View {v}", "path": f"v{v}", "cards": [c(v, i) for i in range(32)]} for v in range(12)]}
    return {"url": URL, "http": http_auth(), "ws": ws_auth() + [['"type":"lovelace/config"', result(dash)]], "sse": []}


def main():
    for name, fx in [("fixtures.json", small()), ("fixtures-500.json", big()), ("fixtures-too-large.json", too_large())]:
        (HERE / name).write_text(json.dumps(fx, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
        report(name, fx)


if __name__ == "__main__":
    main()
