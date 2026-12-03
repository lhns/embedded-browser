#!/usr/bin/env python3
"""Generates the time-zone table of the native Intl (feature js-intl, ADR 0021).

Input: the PyPI `tzdata` wheel (IANA's compiled TZif files), pinned below.
Output: crates/embedded-browser-js/src/intl/tz.bin, read in place from flash by intl/tz.rs.

    python3 tools/intl/gen_tz.py path/to/tzdata-2026.6-py2.py3-none-any.whl

Current rules only (owner decision, ADR 0021): each zone keeps the POSIX TZ string of its TZif
footer, which is exact from the zone's last rule change on. Older dates use today's rules. A
zone whose TZif still lists transitions after GENERATED that are not a yearly DST cycle (its
footer is not in force yet, e.g. Cuba's DST kept until November 2027) gets a fixed rule
instead: the offset it keeps longest in the year from GENERATED (`<-04>4`). A zone with
predicted yearly changes (Gaza) keeps its footer, which approximates them.
Format (little-endian):

    "EBTZ" u8 version=1
    u16 names, u16 rules, u16 countries
    names: (u16 name offset, u8 name length, u16 rule) x names, sorted by ASCII-lowercase
      name; the rule's top bit marks a link (not a primary identifier; tzdata.zi's L lines)
    countries: (2 ASCII bytes, u16 name index) x countries, from zone.tab, sorted
    rules: (u16 offset, u8 length) x rules
    u32 offset of the name text, u32 offset of the rule text, then the two texts
"""
import hashlib
import struct
import sys
import zipfile

WHEEL = "tzdata-2026.6-py2.py3-none-any.whl"  # IANA 2026f
SHA256 = "0a10eec6e13ef16b627fabed9a5f2ba61a62b1c67f327305f4e7e412a70b4aec"
OUT = "crates/embedded-browser-js/src/intl/tz.bin"


GENERATED = 1796256000  # 2026-12-03T00:00Z: the "now" of this table


def parse_tzif(b):
    """The v2 body: transition times, their type indexes, the types (offset, dst)."""
    isutc, isstd, leap, timecnt, typecnt, charcnt = struct.unpack(">6l", b[20:44])
    b = b[44 + timecnt * 5 + typecnt * 6 + charcnt + leap * 8 + isstd + isutc :]
    isutc, isstd, leap, timecnt, typecnt, charcnt = struct.unpack(">6l", b[20:44])
    p = 44
    times = struct.unpack(">%dq" % timecnt, b[p : p + 8 * timecnt])
    idx = b[p + 8 * timecnt : p + 9 * timecnt]
    p += 9 * timecnt
    types = [struct.unpack(">lB", b[p + 6 * i : p + 6 * i + 5]) for i in range(typecnt)]
    return list(times), list(idx), types


def fixed_rule(b):
    """A fixed POSIX rule for the offset in force longest over the year from GENERATED."""
    times, idx, types = parse_tzif(b)
    end = GENERATED + 365 * 86400
    cur = idx[max(i for i, t in enumerate(times) if t <= GENERATED)]
    spans, t0 = {}, GENERATED
    for t, i in zip(times, idx):
        if t <= GENERATED:
            continue
        if t >= end:
            break
        spans[types[cur][0]] = spans.get(types[cur][0], 0) + t - t0
        cur, t0 = i, t
    spans[types[cur][0]] = spans.get(types[cur][0], 0) + end - t0
    off = max(spans, key=spans.get)
    assert off % 3600 == 0, "fixed rules for whole hours only"
    h = off // 3600
    return "<%s%02d>%d" % ("+" if h >= 0 else "-", abs(h), -h)


def footer(b):
    """The POSIX TZ string at the end of a TZif v2+ file."""
    assert b[:4] == b"TZif" and b[4] >= ord("2"), "TZif v2+ expected"
    f = b.rstrip(b"\n")
    return f[f.rindex(b"\n") + 1 :].decode()


def main():
    raw = open(sys.argv[1], "rb").read()
    if hashlib.sha256(raw).hexdigest() != SHA256:
        sys.exit("wheel digest mismatch: expected %s (%s)" % (SHA256, WHEEL))
    z = zipfile.ZipFile(sys.argv[1])
    names = [n.strip() for n in z.read("tzdata/zones").decode().splitlines() if n.strip()]
    zi = z.read("tzdata/zoneinfo/tzdata.zi").decode().splitlines()
    links = {l.split()[2] for l in zi if l.startswith("L ")}
    tab = [l.split("\t") for l in z.read("tzdata/zoneinfo/zone.tab").decode().splitlines()]
    countries = sorted((r[0], r[2]) for r in tab if r and not r[0].startswith("#"))

    rules = []
    rule_of = {}
    for n in names:
        b = z.read("tzdata/zoneinfo/" + n)
        r = footer(b)
        assert r, n
        ahead = [t for t in parse_tzif(b)[0] if t > GENERATED]
        soon = [t for t in ahead if t < GENERATED + 365 * 86400]
        if ahead and not (len(soon) >= 2 and "," in r):
            r = fixed_rule(b)
            print("%s: transitions after the table's date, fixed rule %s" % (n, r))
        if r not in rules:
            rules.append(r)
        rule_of[n] = rules.index(r)
    assert len(rules) < 0x8000

    order = sorted(names, key=str.lower)
    pos = {n: i for i, n in enumerate(order)}
    name_index, name_blob = bytearray(), bytearray()
    for n in order:
        name_index += struct.pack("<HBH", len(name_blob), len(n), rule_of[n] | (0x8000 if n in links else 0))
        name_blob += n.encode()
    country_index = b"".join(cc.encode() + struct.pack("<H", pos[n]) for cc, n in countries)
    rule_index, rule_blob = bytearray(), bytearray()
    for r in rules:
        rule_index += struct.pack("<HB", len(rule_blob), len(r))
        rule_blob += r.encode()
    head = b"EBTZ" + bytes([1]) + struct.pack("<3H", len(names), len(rules), len(countries))
    tables = bytes(name_index) + country_index + bytes(rule_index)
    base = len(head) + len(tables) + 8
    out = head + tables + struct.pack("<2I", base, base + len(name_blob)) + bytes(name_blob) + bytes(rule_blob)
    open(OUT, "wb").write(out)
    print("%s: %d bytes, %d names (%d links), %d rules, %d country entries"
          % (OUT, len(out), len(names), len(links & set(names)), len(rules), len(countries)))


if __name__ == "__main__":
    main()
