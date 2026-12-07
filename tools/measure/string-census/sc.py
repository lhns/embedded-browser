"""Reads a string census dump (sc-*.bin) and prints the census tables.
usage: sc.py <dump> [other dump for lifetime, e.g. rest vs peak] [--top N]"""
import struct, sys, collections, re

SITES = {0: 'other', 1: 'host API (JS_NewStringLen/UTF16)', 2: 'concatenation', 3: 'rope flattening',
         4: 'number to string', 5: 'compile', 6: 'bytecode/body read', 7: 'JSON.parse', 8: 'substring',
         9: 'atom from C chars'}
import os
HDR = int(os.environ.get("HDR", "20"))  # sizeof(JSString): 20 with NDEBUG (devices), 28 without (JS_DUMP_LEAKS link)


def cls(n):
    """compact-arena block size for a request of n bytes (wasm32)"""
    if n <= 128:
        return max(8, (n + 7) // 8 * 8)
    if n <= 256:
        return (n + 15) // 16 * 16
    if n <= 512:
        return (n + 31) // 32 * 32
    return n  # large block: the request


def load(path):
    d = open(path, 'rb').read()
    assert d[:4] == b'SCN1'
    count, seq = struct.unpack_from('<II', d, 4)
    o = 12
    ents = []
    for _ in range(count):
        p, sq, fr, site, rope, usable = struct.unpack_from('<IIIBBI', d, o); o += 18
        e = dict(p=p, seq=sq, frame=fr, site=site, rope=rope, usable=usable)
        if rope:
            ln, wide, depth, rc, lt, lp, rt, rp = struct.unpack_from('<IBBIIIII', d, o); o += 26
            e.update(len=ln, wide=wide, depth=depth, rc=rc, left=(lt, lp), right=(rt, rp), kind=-1, atom=0, data=b'')
        else:
            ln, wide, ka, rc, a, b, nbytes = struct.unpack_from('<IBBIIII', d, o); o += 22
            e.update(len=ln, wide=wide, kind=ka & 15, atom=ka >> 4, rc=rc, a=a, b=b)
            e['data'] = d[o:o + nbytes]; o += nbytes
        ents.append(e)
    nf, = struct.unpack_from('<I', d, o); o += 4
    frames = []
    for _ in range(nf):
        kind, l = struct.unpack_from('<BI', d, o); o += 5
        frames.append((kind, d[o:o + l].decode('utf-8', 'replace'))); o += l
    atom_size, atom_count = struct.unpack_from('<II', d, o)
    return dict(ents=ents, frames=frames, seq=seq, atom_count=atom_count)


def text(e):
    if e['wide']:
        return e['data'].decode('utf-16-le', 'replace')
    return e['data'].decode('latin-1')


def MB(b):
    return f"{b / 1048576:.3f}"


def content_class(t):
    if t == '':
        return 'empty'
    if t.strip() == '':
        return 'whitespace'
    if re.fullmatch(r'-?\d+(\.\d+)?(e[-+]?\d+)?', t):
        return 'number-like'
    if re.match(r'^M[\d .,\-lLhHvVcCsSqQtTaAzZmM]+$', t) and len(t) > 20:
        return 'SVG path data'
    if t[:1] in '{[' and t.rstrip()[-1:] in '}]' and len(t) > 40:
        return 'JSON text'
    if re.search(r'https?://|^/[\w\-./]+(\?|$)|\.(js|css|png|svg|json)\b', t):
        return 'URL/path'
    if t.lstrip().startswith('<') or re.search(r'<[a-z][\w-]*[\s>]', t):
        return 'HTML/markup'
    if re.search(r'[{};]\s*$|:\s*[^;]+;', t) and re.search(r'[a-z-]+\s*:', t):
        return 'CSS'
    if re.fullmatch(r'[A-Za-z_$][\w$]*', t):
        return 'identifier'
    if re.fullmatch(r'[\w\-]+(\.[\w\-]+)+', t):
        return 'dotted key'
    if ' ' in t:
        return 'text with spaces'
    return 'other'


def rows(title, items, total=None, n=None):
    print(f"\n### {title}")
    print("| | count | MB | % |")
    print("|---|---|---|---|")
    tot = total if total is not None else sum(b for _, (c, b) in items)
    for k, (c, b) in (items[:n] if n else items):
        print(f"| {k} | {c} | {MB(b)} | {100 * b / tot if tot else 0:.1f} |")


def agg(ents, key):
    m = collections.defaultdict(lambda: [0, 0])
    for e in ents:
        k = key(e)
        m[k][0] += 1
        m[k][1] += e['usable']
    return sorted(((k, tuple(v)) for k, v in m.items()), key=lambda x: -x[1][1])


def main():
    args = [a for a in sys.argv[1:] if not a.startswith('--')]
    top = 30
    if '--top' in sys.argv:
        top = int(sys.argv[sys.argv.index('--top') + 1])
    D = load(args[0])
    ents, frames = D['ents'], D['frames']
    strs = [e for e in ents if not e['rope']]
    ropes = [e for e in ents if e['rope']]
    total = sum(e['usable'] for e in ents)
    print(f"# {args[0]}: {len(ents)} entries, {MB(total)} MB (block sizes), seq {D['seq']}, atoms {D['atom_count']}")

    def kindname(e):
        if e['rope']:
            return 'rope node'
        a = {0: 'value', 1: 'atom (string)', 2: 'atom (global symbol)', 3: 'atom (symbol)'}[e['atom']]
        k = {0: '', 1: ', slice', 2: ', regexp bytecode'}[e['kind']]
        return a + k
    rows('By kind', agg(ents, kindname), total)

    # regexp external buffers are counted via 'b' (usable of the external block)
    rx = [e for e in strs if e['kind'] == 2]
    if rx:
        print(f"\nregexp bytecode buffers (outside the string blocks): {len(rx)}, {MB(sum(e['b'] for e in rx))} MB")

    vals = [e for e in strs if e['atom'] == 0 and e['kind'] != 2]
    atoms = [e for e in strs if e['atom'] == 1]
    vtot = sum(e['usable'] for e in vals)
    print(f"\nvalue strings: {len(vals)}, {MB(vtot)} MB; string atoms: {len(atoms)}, {MB(sum(e['usable'] for e in atoms))} MB")

    def fkind(e):
        return {0: 'no frame (host)', 1: 'bytecode', 2: 'native'}[frames[e['frame']][0]]
    rows('Values by site', agg(vals, lambda e: SITES.get(e['site'], e['site'])), vtot)
    rows('Values by site and frame kind', agg(vals, lambda e: f"{SITES.get(e['site'], e['site'])} / {fkind(e)}"), vtot)
    rows(f'Values by frame (top {top})', agg(vals, lambda e: f"{fkind(e)}: {frames[e['frame']][1]} / {SITES.get(e['site'])}"), vtot, top)
    rows('Atoms by site', agg(atoms, lambda e: SITES.get(e['site'], e['site'])), sum(e['usable'] for e in atoms))
    rows(f'Atoms by frame (top {top // 2})', agg(atoms, lambda e: f"{fkind(e)}: {frames[e['frame']][1]} / {SITES.get(e['site'])}"), sum(e['usable'] for e in atoms), top // 2)

    # encoding
    def enc(e):
        if not e['wide']:
            return '8-bit'
        t = e['data']
        lat = all(t[i + 1] == 0 for i in range(0, len(t), 2))
        return '16-bit, Latin-1 only' if lat else '16-bit, needs 16'
    rows('Values by encoding', agg(vals, enc), vtot)
    rows('Atoms by encoding', agg(atoms, enc), None)
    nar = 0
    nar_n = 0
    for e in vals + atoms:
        if e['wide'] and e['kind'] == 0 and enc(e) == '16-bit, Latin-1 only':
            nar += e['usable'] - cls(HDR + e['len'] + 1)
            nar_n += 1
    print(f"\nnarrowing the Latin-1-only 16-bit strings (normal kind) would save {MB(nar)} MB over {nar_n} strings")
    # wide strings that need 16: how many non-latin1 chars
    w16 = [e for e in vals if e['wide'] and enc(e) == '16-bit, needs 16']
    if w16:
        few = 0
        for e in w16:
            t = text(e)
            nl = sum(1 for c in t if ord(c) > 255)
            if nl * 20 < len(t):
                few += e['usable']
        print(f"16-bit values that need 16 but have under 5 % non-Latin-1 characters: {MB(few)} MB")

    # sizes
    def sb(e):
        n = e['len']
        for lim in (8, 16, 32, 64, 128, 256, 512, 1024, 4096, 16384, 65536):
            if n <= lim:
                return f"<= {lim}"
        return "> 64K"
    order = ['<= 8', '<= 16', '<= 32', '<= 64', '<= 128', '<= 256', '<= 512', '<= 1024', '<= 4096', '<= 16384', '<= 65536', '> 64K']
    a = dict(agg(vals, sb))
    rows('Values by length (characters)', [(k, a[k]) for k in order if k in a], vtot)
    hdr = sum(cls(HDR + 1) if False else 0 for e in vals)
    hdrb = sum(HDR for e in vals if e['kind'] == 0)
    print(f"\nheaders (20 B each) in values: {MB(hdrb)} MB; rounding to block classes: "
          f"{MB(sum(e['usable'] - (HDR + (e['len'] << e['wide']) + 1 - e['wide']) for e in vals if e['kind'] == 0))} MB")

    # content classes
    rows('Values by content', agg(vals, lambda e: content_class(text(e)) if e['kind'] != 1 else 'slice (content in parent)'), vtot)

    # duplication: values and atoms by content
    groups = collections.defaultdict(list)
    for e in vals + atoms:
        if e['kind'] == 0:
            groups[text(e)].append(e)
    dup_save = dup_n = 0
    dup_vv = 0  # values duplicating values
    dup_va = 0  # values whose content is also an atom
    by_class = collections.defaultdict(lambda: [0, 0])
    big = []
    for t, g in groups.items():
        if len(g) < 2:
            continue
        g.sort(key=lambda e: (-e['atom'], -e['usable']))
        keep = g[0]
        extra = sum(e['usable'] for e in g[1:])
        dup_save += extra
        dup_n += len(g) - 1
        if keep['atom']:
            dup_va += extra
        else:
            dup_vv += extra
        c = content_class(t)
        by_class[c][0] += len(g) - 1
        by_class[c][1] += extra
        big.append((extra, len(g), t[:80], collections.Counter(SITES.get(e['site']) for e in g).most_common(2)))
    print(f"\n### Duplicates (normal strings with the same contents)\n"
          f"copies beyond the first: {dup_n}, {MB(dup_save)} MB; of it values equal to an atom {MB(dup_va)} MB, "
          f"values equal to values only {MB(dup_vv)} MB")
    rows('Duplicate bytes by content', sorted(((k, tuple(v)) for k, v in by_class.items()), key=lambda x: -x[1][1]), dup_save)
    print("\n| extra bytes | copies | contents | sites |\n|---|---|---|---|")
    for extra, n, t, s in sorted(big, reverse=True)[:top]:
        print(f"| {extra} | {n} | `{t!r}` | {s} |")
    # duplicates by site of the copies
    dsite = collections.defaultdict(lambda: [0, 0])
    for t, g in groups.items():
        if len(g) < 2:
            continue
        for e in g[1:]:
            k = f"{SITES.get(e['site'])} / {fkind(e)}"
            dsite[k][0] += 1
            dsite[k][1] += e['usable']
    rows('Duplicate copies by site', sorted(((k, tuple(v)) for k, v in dsite.items()), key=lambda x: -x[1][1]), dup_save)

    # slices
    sl = [e for e in strs if e['kind'] == 1]
    if sl:
        by_parent = collections.Counter(e['a'] for e in sl)
        bp = {e['p']: e for e in strs}
        held = 0
        for pp, n in by_parent.items():
            par = bp.get(pp)
            if par and par['rc'] <= n:
                held += par['usable']
        print(f"\nslices: {len(sl)} ({MB(sum(e['usable'] for e in sl))} MB) over {len(by_parent)} parents; "
              f"parents held only by slices: {MB(held)} MB")
    # ropes
    if ropes:
        flat = sum(1 for e in ropes if e['right'][0] == -7 or False)
        print(f"\nropes: {len(ropes)} nodes, {MB(sum(e['usable'] for e in ropes))} MB, total length {sum(e['len'] for e in ropes)}")

    if len(args) > 1:
        R = load(args[1])
        ids = {(e['p'], e['seq']) for e in R['ents']}
        surv = [e for e in ents if (e['p'], e['seq']) in ids]
        gone = [e for e in ents if (e['p'], e['seq']) not in ids]
        print(f"\n### Lifetime against {args[1]}\nlive here and there: {len(surv)}, {MB(sum(e['usable'] for e in surv))} MB; "
              f"only here: {len(gone)}, {MB(sum(e['usable'] for e in gone))} MB")
        rows('Only here, by kind and site', agg(gone, lambda e: f"{kindname(e)} / {SITES.get(e['site'])}"), None, top)
        rows(f'Only here, by frame (top {top // 2})', agg(gone, lambda e: f"{fkind(e)}: {frames[e['frame']][1]} / {SITES.get(e['site'])}"), None, top // 2)


main()
