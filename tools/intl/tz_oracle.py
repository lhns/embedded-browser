#!/usr/bin/env python3
"""Offsets of every zone of the pinned tzdata wheel, for the tz.rs oracle fixtures.

    python3 -I tools/intl/tz_oracle.py path/to/tzdata-2026.6-py2.py3-none-any.whl [explicit]

Prints one line per zone: name, offset at 2027-01-15T12:00Z, at 2027-07-15T12:00Z (seconds), then
for each of the first two transitions of 2027 `unix_time:before:after`. Python's zoneinfo reads
the same TZif files gen_tz.py takes the rules from.

With the argument `explicit`, prints instead one line for each zone whose TZif lists transitions
after gen_tz.py's GENERATED (Cuba, Gaza, Hebron): the name, then every transition in the window
gen_tz.py stores, as `unix_time:before:after`.
"""
import hashlib, io, struct, sys, zipfile
from datetime import datetime, timezone
from zoneinfo import ZoneInfo

SHA256 = "0a10eec6e13ef16b627fabed9a5f2ba61a62b1c67f327305f4e7e412a70b4aec"
UTC = timezone.utc
T0 = int(datetime(2027, 1, 1, tzinfo=UTC).timestamp())
T1 = int(datetime(2028, 1, 1, tzinfo=UTC).timestamp())
GENERATED = 1796256000  # gen_tz.py
WINDOW = (GENERATED - 365 * 86400, GENERATED + 15 * 365 * 86400)  # gen_tz.py


def last_transition(b):
    """The time of the last transition of the TZif v2 body (0 if none)."""
    n = struct.unpack(">6l", b[20:44])
    b = b[44 + n[3] * 5 + n[4] * 6 + n[5] + n[2] * 8 + n[1] + n[0] :]
    timecnt = struct.unpack(">6l", b[20:44])[3]
    if not timecnt:
        return 0
    return struct.unpack(">q", b[44 + 8 * (timecnt - 1) : 52 + 8 * (timecnt - 1)])[0]


def transitions(off, lo, hi, limit=None):
    """`time:before:after` of every offset change in [lo, hi), found hour by hour then bisected."""
    out, prev, t = [], off(lo - 1), lo
    while t < hi and (limit is None or len(out) < limit):
        if off(t) != prev:
            a, b = t - 3600, t  # the change is in (a, b]
            while b - a > 1:
                mid = (a + b) // 2
                if off(mid) == prev:
                    a = mid
                else:
                    b = mid
            out.append("%d:%d:%d" % (b, prev, off(b)))
            prev = off(b)
        t += 3600
    return out


def main():
    raw = open(sys.argv[1], "rb").read()
    if hashlib.sha256(raw).hexdigest() != SHA256:
        sys.exit("wheel digest mismatch")
    explicit = sys.argv[2:] == ["explicit"]
    z = zipfile.ZipFile(io.BytesIO(raw))
    names = [n.strip() for n in z.read("tzdata/zones").decode().splitlines() if n.strip()]
    for n in names:
        b = z.read("tzdata/zoneinfo/" + n)
        tz = ZoneInfo.from_file(io.BytesIO(b), key=n)
        off = lambda t: int(datetime.fromtimestamp(t, tz).utcoffset().total_seconds())
        if explicit:
            if last_transition(b) > GENERATED:
                print("\t".join([n] + transitions(off, *WINDOW)))
            continue
        out = [n, str(off(T0 + 14 * 86400 + 43200)), str(off(T0 + 195 * 86400 + 43200))]
        out += transitions(off, T0, T1, 2)
        print("\t".join(out))


main()
