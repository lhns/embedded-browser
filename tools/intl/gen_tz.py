#!/usr/bin/env python3
"""Generates the time-zone table of the native Intl (feature js-intl, ADR 0021).

Input: the PyPI `tzdata` wheel (IANA's compiled TZif files), pinned below.
Output: crates/embedded-browser-js/src/intl/tz.bin, read in place from flash by intl/tz.rs.

    python3 tools/intl/gen_tz.py path/to/tzdata-2026.6-py2.py3-none-any.whl

Current rules only (owner decision, ADR 0021): each zone keeps the POSIX TZ string of its TZif
footer, which is exact from the zone's last rule change on. Older dates use today's rules.
A zone whose TZif still lists transitions after GENERATED (Cuba: DST kept until November 2027;
Gaza and Hebron: Ramadan-driven changes listed to 2086, which the footer only approximates)
also keeps those: the transitions in [GENERATED - 1 year, GENERATED + 15 years) with the type
in force before the first one, used instead of the footer up to the end of that list (the
window's end, or the file's last transition if earlier), the footer from then on.

Format (little-endian), version 2:

    "EBTZ" u8 version=2
    u16 names, u16 rules, u16 countries, u16 lists
    names: (u16 name offset, u8 name length, u16 rule) x names, sorted by ASCII-lowercase
      name; the rule's top bit marks a link (not a primary identifier; tzdata.zi's L lines)
    countries: (2 ASCII bytes, u16 name index) x countries, from zone.tab, sorted
    rules: (u16 offset, u8 length) x rules
    lists: (u16 name index, u32 offset into the list text) x lists, sorted by name index
    u32 offset of the name text, u32 offset of the rule text, u32 offset of the list text,
      then the three texts
    list text, one per distinct list: u16 n, u32 end (UTC seconds; the footer applies from
      there), then n+1 records of 16 bytes: u32 start (UTC seconds; 0 for the first, the type
      in force before the first transition), i32 offset (seconds east), u8 is_dst, 7 bytes
      abbreviation (zero padded)
"""
import hashlib
import struct
import sys
import zipfile

WHEEL = "tzdata-2026.6-py2.py3-none-any.whl"  # IANA 2026f
SHA256 = "0a10eec6e13ef16b627fabed9a5f2ba61a62b1c67f327305f4e7e412a70b4aec"
OUT = "crates/embedded-browser-js/src/intl/tz.bin"


GENERATED = 1796256000  # 2026-12-03T00:00Z: the "now" of this table
WINDOW = (GENERATED - 365 * 86400, GENERATED + 15 * 365 * 86400)  # tz_oracle.py has the same


def parse_tzif(b):
    """The v2 body: transition times, their type indexes, the types (offset, dst, abbreviation)."""
    isutc, isstd, leap, timecnt, typecnt, charcnt = struct.unpack(">6l", b[20:44])
    b = b[44 + timecnt * 5 + typecnt * 6 + charcnt + leap * 8 + isstd + isutc :]
    isutc, isstd, leap, timecnt, typecnt, charcnt = struct.unpack(">6l", b[20:44])
    p = 44
    times = struct.unpack(">%dq" % timecnt, b[p : p + 8 * timecnt])
    idx = b[p + 8 * timecnt : p + 9 * timecnt]
    p += 9 * timecnt
    raw = [struct.unpack(">lBB", b[p + 6 * i : p + 6 * i + 6]) for i in range(typecnt)]
    chars = b[p + 6 * typecnt : p + 6 * typecnt + charcnt]
    types = [(o, d, chars[a : chars.index(0, a)].decode()) for o, d, a in raw]
    return list(times), list(idx), types


def explicit_list(b):
    """The list text of a zone with transitions after GENERATED, else None."""
    times, idx, types = parse_tzif(b)
    if not times or times[-1] <= GENERATED:
        return None
    lo, hi = WINDOW
    before = [i for i, t in enumerate(times) if t < lo]
    first = types[idx[before[-1]]] if before else types[0]
    recs = [(0, first)] + [(t, types[i]) for t, i in zip(times, idx) if lo <= t < hi]
    end = hi if times[-1] >= hi else times[-1] + 1
    out = struct.pack("<HI", len(recs) - 1, end)
    for t, (off, dst, abbr) in recs:
        assert 0 <= t < 1 << 32 and len(abbr) <= 7, (t, abbr)
        out += struct.pack("<IiB7s", t, off, dst, abbr.encode())
    return out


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
    lists = {}  # zone -> list text
    for n in names:
        b = z.read("tzdata/zoneinfo/" + n)
        r = footer(b)
        assert r, n
        lst = explicit_list(b)
        if lst:
            lists[n] = lst
            print("%s: %d explicit transitions" % (n, struct.unpack("<H", lst[:2])[0]))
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
    list_blob, list_at = bytearray(), {}
    for l in lists.values():
        if l not in list_at:
            list_at[l] = len(list_blob)
            list_blob += l
    list_index = b"".join(struct.pack("<HI", pos[n], list_at[lists[n]]) for n in sorted(lists, key=pos.get))
    head = b"EBTZ" + bytes([2]) + struct.pack("<4H", len(names), len(rules), len(countries), len(lists))
    tables = bytes(name_index) + country_index + bytes(rule_index) + list_index
    base = len(head) + len(tables) + 12
    out = (
        head + tables
        + struct.pack("<3I", base, base + len(name_blob), base + len(name_blob) + len(rule_blob))
        + bytes(name_blob) + bytes(rule_blob) + bytes(list_blob)
    )
    open(OUT, "wb").write(out)
    print("%s: %d bytes, %d names (%d links), %d rules, %d country entries, %d lists"
          % (OUT, len(out), len(names), len(links & set(names)), len(rules), len(countries), len(lists)))


if __name__ == "__main__":
    main()
