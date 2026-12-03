#!/usr/bin/env python3
"""Offsets of every zone of the pinned tzdata wheel, for the tz.rs oracle fixture.

    python3 -I tools/intl/tz_oracle.py path/to/tzdata-2026.6-py2.py3-none-any.whl

Prints one line per zone: name, offset at 2027-01-15T12:00Z, at 2027-07-15T12:00Z (seconds), then
for each of the first two transitions of 2027 `unix_time:before:after`. Python's zoneinfo reads
the same TZif files gen_tz.py takes the rules from, but their full history, so zones whose
rule is not the file's footer (Cuba) differ; gen_fixtures.mjs lists them in SKIP.
"""
import hashlib, io, sys, zipfile
from datetime import datetime, timedelta, timezone
from zoneinfo import ZoneInfo

SHA256 = "0a10eec6e13ef16b627fabed9a5f2ba61a62b1c67f327305f4e7e412a70b4aec"
UTC = timezone.utc
T0 = int(datetime(2027, 1, 1, tzinfo=UTC).timestamp())
T1 = int(datetime(2028, 1, 1, tzinfo=UTC).timestamp())


def main():
    raw = open(sys.argv[1], "rb").read()
    if hashlib.sha256(raw).hexdigest() != SHA256:
        sys.exit("wheel digest mismatch")
    z = zipfile.ZipFile(io.BytesIO(raw))
    names = [n.strip() for n in z.read("tzdata/zones").decode().splitlines() if n.strip()]
    for n in names:
        tz = ZoneInfo.from_file(io.BytesIO(z.read("tzdata/zoneinfo/" + n)), key=n)
        off = lambda t: int(datetime.fromtimestamp(t, tz).utcoffset().total_seconds())
        out = [n, str(off(T0 + 14 * 86400 + 43200)), str(off(T0 + 195 * 86400 + 43200))]
        prev = off(T0 - 1)
        t = T0
        while t < T1 and len(out) < 5:
            cur = off(t)
            if cur != prev:
                lo, hi = t - 3600, t  # the change is in (lo, hi]
                while hi - lo > 1:
                    mid = (lo + hi) // 2
                    if off(mid) == prev:
                        lo = mid
                    else:
                        hi = mid
                out.append("%d:%d:%d" % (hi, prev, cur))
                prev = cur
            t += 3600
        print("\t".join(out))


main()
