#!/usr/bin/env python3
"""Object census analysis (measurement only; docs/js/runtime-objects.md).

usage: oc.py <oc-*.txt> [more dumps...]   (reads <dump>.w beside each, if present)

Every size is a block size: the arena class the fork's allocator gives (8-byte steps to 128,
then 16 and 32 to 512), or the request for larger blocks.
"""
import collections
import os
import sys

MB = 1 << 20


def cls(n):
    if n <= 0:
        return 0
    if n <= 128:
        return (n + 7) & ~7
    if n <= 256:
        return (n + 15) & ~15
    if n <= 512:
        return (n + 31) & ~31
    return n


def load(path):
    d = dict(O=[], S={}, G=[], F={}, C={}, W={}, head='')
    for line in open(path, encoding='utf-8', errors='replace'):
        t = line.rstrip('\n').split(' ')
        k = t[0]
        if k == 'O':
            nv = [int(x) for x in t[7].split(',')]
            ins = [int(x) for x in t[18].split(',')]
            d['O'].append(dict(
                ptr=t[1], cls=int(t[2]), flags=int(t[3]), rc=int(t[4]), shape=t[5],
                prop=int(t[6]), nv=nv, acap=int(t[8]), acount=int(t[9]), ablock=int(t[10]),
                extra=int(t[11]), extra_n=int(t[12]), fn=int(t[13]), weak=int(t[14]),
                frame=int(t[15]), site=int(t[16]), seq=int(t[17]), ins=ins))
        elif k == 'S':
            names = t[10] if len(t) > 10 else ''
            d['S'][t[1]] = dict(block=int(t[2]), hsize=int(t[3]), psize=int(t[4]),
                                pcount=int(t[5]), deleted=int(t[6]), hashed=int(t[7]),
                                rc=int(t[8]), proto=t[9], names=names, users=0)
        elif k == 'G':
            d['G'].append(dict(type=int(t[1]), block=int(t[3]), rc=int(t[4]),
                               extra=int(t[5]), detail=int(t[6])))
        elif k == 'F':
            d['F'][int(t[1])] = ' '.join(t[3:])
        elif k == 'C':
            d['C'][int(t[1])] = ' '.join(t[2:])
        elif k == 'OCN1':
            d['head'] = line.strip()
            d['sizeof_object'] = int(t[6])
            d['sizeof_shape'] = int(t[8])
    wp = path + '.w'
    if os.path.exists(wp):
        for line in open(wp):
            t = line.split()
            d['W'][t[1]] = dict(kind=t[2], data=int(t[3]), ce=int(t[4]), anchor=int(t[5]),
                                members=int(t[6]))
    for o in d['O']:
        s = d['S'].get(o['shape'])
        if s:
            s['users'] += 1
    return d


# quickjs-ng's class ids (quickjs.c, enum JS_CLASS_*)
ID_GROUP = {1: 'plain object', 2: 'array', 3: 'Error', 4: 'boxed primitive', 5: 'boxed primitive',
            6: 'boxed primitive', 7: 'boxed primitive', 8: 'arguments', 9: 'arguments', 10: 'Date',
            11: 'module namespace', 12: 'native function', 13: 'function (closure)',
            14: 'bound function', 15: 'native function', 16: 'native function',
            17: 'function (closure)', 18: 'iterator', 19: 'RegExp', 20: 'typed array / buffer',
            21: 'typed array / buffer', 35: 'boxed primitive', 36: 'Map/Set', 37: 'Map/Set',
            38: 'Map/Set', 39: 'Map/Set', 49: 'generator', 51: 'Proxy', 52: 'Promise',
            53: 'promise / async internals', 54: 'promise / async internals',
            55: 'function (closure)', 56: 'promise / async internals',
            57: 'promise / async internals', 59: 'function (closure)', 60: 'generator',
            62: 'WeakRef'}
for _i in range(22, 35):
    ID_GROUP[_i] = 'typed array / buffer'
for _i in range(40, 49):
    ID_GROUP.setdefault(_i, 'iterator')


def group(d, o):
    g = ID_GROUP.get(o['cls'])
    if g:
        return g
    return 'host or other: ' + d['C'].get(o['cls'], str(o['cls']))


def obj_bytes(d, o):
    return cls(d['sizeof_object'])


def row(label, n, b, *rest):
    cells = [label, f'{n:,}'.replace(',', ' '), f'{b / MB:.3f}'] + list(rest)
    return '| ' + ' | '.join(cells) + ' |'


def used_slots(d, o):
    s = d['S'].get(o['shape'])
    return (s['pcount'] - s['deleted']) if s else 0


def report(path):
    d = load(path)
    O = d['O']
    print(f'## {path}\n')
    print(d['head'])
    ob = cls(d['sizeof_object'])
    tot_obj = len(O) * ob
    tot_prop = sum(o['prop'] for o in O)
    tot_arr = sum(o['ablock'] for o in O)
    tot_extra = sum(o['extra'] for o in O)
    tot_shape = sum(s['block'] for s in d['S'].values())
    g_by = collections.defaultdict(lambda: [0, 0])
    for g in d['G']:
        g_by[g['type']][0] += 1
        g_by[g['type']][1] += g['block'] + g['extra']
    print(f'\nobjects {len(O)} x {ob} B = {tot_obj / MB:.3f} MB; property arrays '
          f'{tot_prop / MB:.3f}; fast-array values {tot_arr / MB:.3f}; attached blocks '
          f'{tot_extra / MB:.3f}; shapes {len(d["S"])} = {tot_shape / MB:.3f}; other GC '
          + ', '.join(f'type{t} {c[0]} = {c[1] / MB:.3f}' for t, c in sorted(g_by.items())))

    # by class
    print('\n### By class\n')
    print('| class | count | MB total | object | props | array values | attached | own props (mean) | prop slack MB |')
    print('|---|---|---|---|---|---|---|---|---|')
    by = collections.defaultdict(lambda: [0, 0, 0, 0, 0, 0, 0])
    for o in O:
        g = group(d, o)
        if o['flags'] & 1:
            g = 'prototype (' + g + ')'
        u = used_slots(d, o)
        r = by[g]
        r[0] += 1
        r[1] += ob
        r[2] += o['prop']
        r[3] += o['ablock']
        r[4] += o['extra']
        r[5] += u
        r[6] += o['prop'] - 8 * u
    for g, r in sorted(by.items(), key=lambda kv: -(kv[1][1] + kv[1][2] + kv[1][3] + kv[1][4])):
        t = r[1] + r[2] + r[3] + r[4]
        print(row(g, r[0], t, f'{r[1] / MB:.3f}', f'{r[2] / MB:.3f}', f'{r[3] / MB:.3f}',
                  f'{r[4] / MB:.3f}', f'{r[5] / r[0]:.1f}', f'{r[6] / MB:.3f}'))

    # by site and frame
    sites = {255: 'before the census', 0: 'other', 1: 'host API', 2: 'concat', 3: 'rope',
             4: 'number', 5: 'compile/eval', 6: 'body read', 7: 'JSON.parse', 8: 'substring',
             9: 'atom'}
    print('\n### By site\n')
    print('| site | count | MB (object + props + arrays + attached) |')
    print('|---|---|---|')
    bs = collections.defaultdict(lambda: [0, 0])
    for o in O:
        b = ob + o['prop'] + o['ablock'] + o['extra']
        bs[sites.get(o['site'], o['site'])][0] += 1
        bs[sites.get(o['site'], o['site'])][1] += b
    for k, v in sorted(bs.items(), key=lambda kv: -kv[1][1]):
        print(row(str(k), v[0], v[1]))
    print('\n### By creating frame (top 40)\n')
    print('| frame | count | MB | classes |')
    print('|---|---|---|---|')
    bf = collections.defaultdict(lambda: [0, 0, collections.Counter()])
    for o in O:
        b = ob + o['prop'] + o['ablock'] + o['extra']
        f = d['F'].get(o['frame'], '?') if o['frame'] >= 0 else '?'
        bf[f][0] += 1
        bf[f][1] += b
        bf[f][2][group(d, o)] += 1
    for k, v in sorted(bf.items(), key=lambda kv: -kv[1][1])[:40]:
        top = ', '.join(f'{g} {c}' for g, c in v[2].most_common(3))
        print(row(k[:70].replace('|', '/'), v[0], v[1], top))

    # own property count
    print('\n### By own property count (named properties; array elements apart)\n')
    print('| own props | objects | prop arrays MB | slack MB | slots allocated / used |')
    print('|---|---|---|---|---|')
    bins = [(0, 0), (1, 1), (2, 2), (3, 3), (4, 4), (5, 8), (9, 16), (17, 32), (33, 64),
            (65, 10 ** 9)]
    for lo, hi in bins:
        sel = [o for o in O if lo <= used_slots(d, o) <= hi]
        if not sel:
            continue
        pb = sum(o['prop'] for o in sel)
        us = sum(used_slots(d, o) for o in sel)
        print(row(f'{lo}' if lo == hi else f'{lo}-{hi}', len(sel), pb,
                  f'{(pb - 8 * us) / MB:.3f}', f'{pb // 8} / {us}'))

    # property slack decomposition
    print('\n### Property-array slack\n')
    sl_size = sl_class = 0
    sl_shared = sl_unique = 0
    sl_empty = 0
    for o in O:
        s = d['S'].get(o['shape'])
        if not s:
            continue
        u = s['pcount'] - s['deleted']
        a = s['psize']
        slack = o['prop'] - 8 * u
        sl_size += 8 * (a - u)
        sl_class += o['prop'] - 8 * a
        if s['users'] > 1:
            sl_shared += slack
        else:
            sl_unique += slack
        if u == 0:
            sl_empty += o['prop']
    print(f'- total slack {(sl_size + sl_class) / MB:.3f} MB: shape prop_size over used '
          f'{sl_size / MB:.3f}, block class over prop_size {sl_class / MB:.3f}')
    print(f'- on shared shapes {sl_shared / MB:.3f}, on one-object shapes {sl_unique / MB:.3f}; '
          f'property arrays of objects with no property {sl_empty / MB:.3f}')
    tight = sum(cls(8 * max(used_slots(d, o), 1)) if used_slots(d, o) else 0 for o in O)
    print(f'- if every array were sized to its used slots (none for no property): '
          f'{tight / MB:.3f} MB against {tot_prop / MB:.3f}')

    # shapes
    print('\n### Shapes\n')
    print('| objects using it | shapes | MB | hashed | with deleted | mean props | header MB | hash table MB | prop slots MB | prop slack MB |')
    print('|---|---|---|---|---|---|---|---|---|---|')
    hdr = d['sizeof_shape']
    sb = collections.defaultdict(lambda: [0, 0, 0, 0, 0, 0, 0, 0, 0])
    for s in d['S'].values():
        u = s['users']
        k = '0' if u == 0 else '1' if u == 1 else '2-9' if u < 10 else '10-99' if u < 100 else '100+'
        r = sb[k]
        r[0] += 1
        r[1] += s['block']
        r[2] += s['hashed']
        r[3] += s['deleted'] > 0
        r[4] += s['pcount']
        r[5] += hdr
        r[6] += 4 * s['hsize']
        r[7] += 8 * s['psize']
        r[8] += 8 * (s['psize'] - s['pcount'])
    for k in ['0', '1', '2-9', '10-99', '100+']:
        if k not in sb:
            continue
        r = sb[k]
        print(row(k, r[0], r[1], str(r[2]), str(r[3]), f'{r[4] / r[0]:.1f}', f'{r[5] / MB:.3f}',
                  f'{r[6] / MB:.3f}', f'{r[7] / MB:.3f}', f'{r[8] / MB:.3f}'))
    # one-object shapes by user class
    print('\nOne-object shapes by the class of their object:\n')
    print('| class | shapes | MB | mean props |')
    print('|---|---|---|---|')
    owner = {}
    for o in O:
        if d['S'].get(o['shape'], {}).get('users') == 1:
            owner[o['shape']] = o
    bo = collections.defaultdict(lambda: [0, 0, 0])
    for sp, o in owner.items():
        s = d['S'][sp]
        g = group(d, o)
        if o['flags'] & 1:
            g = 'prototype (' + g + ')'
        bo[g][0] += 1
        bo[g][1] += s['block']
        bo[g][2] += s['pcount']
    for g, r in sorted(bo.items(), key=lambda kv: -kv[1][1])[:15]:
        print(row(g, r[0], r[1], f'{r[2] / r[0]:.1f}'))
    print('\nLargest shapes:\n')
    for sp, s in sorted(d['S'].items(), key=lambda kv: -kv[1]['block'])[:12]:
        print(f'- {s["block"]} B, {s["pcount"]} props ({s["deleted"]} deleted), size '
              f'{s["psize"]}, hash {s["hsize"]}, users {s["users"]}, hashed {s["hashed"]}: '
              f'{s["names"][:80]}')

    # arrays
    print('\n### Arrays\n')
    arrs = [o for o in O if o['cls'] == 2]
    fast = [o for o in arrs if o['flags'] & 2]
    cap_slack = sum(o['ablock'] - 8 * o['acount'] for o in fast)
    print(f'- arrays {len(arrs)}, fast {len(fast)}; values blocks {sum(o["ablock"] for o in fast) / MB:.3f} MB, '
          f'elements {sum(o["acount"] for o in fast)}, capacity slack {cap_slack / MB:.3f} MB '
          f'(block over count x 8)')
    print(f'- empty fast arrays {sum(1 for o in fast if o["acount"] == 0)}; '
          f'not fast {len(arrs) - len(fast)} '
          f'(props {sum(o["prop"] for o in arrs if not o["flags"] & 2) / MB:.3f} MB)')
    hb = collections.Counter()
    hs = collections.Counter()
    for o in fast:
        n = o['acount']
        k = '0' if n == 0 else '1' if n == 1 else '2-4' if n <= 4 else '5-16' if n <= 16 else '17-256' if n <= 256 else '257+'
        hb[k] += 1
        hs[k] += o['ablock'] - 8 * n
    print('- by length: ' + ', '.join(f'{k}: {hb[k]} (slack {hs[k] / MB:.3f})'
                                       for k in ['0', '1', '2-4', '5-16', '17-256', '257+'] if hb[k]))

    # functions
    print('\n### Functions and closures\n')
    fns = [o for o in O if group(d, o) == 'function (closure)']
    with_refs = [o for o in fns if o['extra_n'] > 0]
    print(f'- function objects {len(fns)} ({len(fns) * ob / MB:.3f} MB objects, '
          f'{sum(o["prop"] for o in fns) / MB:.3f} props); with closure variables '
          f'{len(with_refs)}, var_refs arrays {sum(o["extra"] for o in fns) / MB:.3f} MB '
          f'({sum(o["extra_n"] for o in fns)} slots)')
    vr = [g for g in d['G'] if g['type'] == 3]
    print(f'- var refs {len(vr)}, {sum(g["block"] for g in vr) / MB:.3f} MB; detached '
          f'{sum(1 for g in vr if g["detail"] & 1)}, holding an object '
          f'{sum(1 for g in vr if g["detail"] & 4)}')
    per_fn = collections.Counter(o['fn'] for o in fns)
    print('- most-instantiated functions: ' + '; '.join(
        f'{d["F"].get(k, "?")[:50]} x{c}' for k, c in per_fn.most_common(10)))
    own = collections.Counter(used_slots(d, o) for o in fns)
    print('- own properties of function objects: ' + ', '.join(
        f'{k}: {c}' for k, c in sorted(own.items())[:8]))
    bfs = [o for o in O if group(d, o) == 'bound function']
    print(f'- bound functions {len(bfs)}: objects {len(bfs) * ob / MB:.3f}, records '
          f'{sum(o["extra"] for o in bfs) / MB:.3f}, props {sum(o["prop"] for o in bfs) / MB:.3f} MB')

    # references: what keeps objects alive
    print('\n### Incoming references (all objects)\n')
    tot_in = [0] * 7
    for o in O:
        for i in range(7):
            tot_in[i] += o['ins'][i]
    print('- from properties %d, array elements %d, closure variables %d, shapes (as proto) %d, '
          'maps %d, bound functions %d, other known %d' % tuple(tot_in))

    # wrappers
    if d['W']:
        print('\n### Node wrappers\n')
        byp = {o['ptr']: o for o in O}
        rows = collections.defaultdict(lambda: [0, 0])
        drop = [0, 0, 0]
        for p, w in d['W'].items():
            o = byp.get(p)
            if not o:
                continue
            u = used_slots(d, o)
            other = o['rc'] - sum(o['ins']) - (0 if w['anchor'] else 1)
            unmodified = (u == 0 and w['data'] == 0 and w['ce'] == 0 and o['weak'] == 0 and
                          not (w['anchor'] and w['members']))
            only_anchor = unmodified and o['rc'] == (0 if w['anchor'] else 1)
            key = (w['kind'], 'own props' if u else 'no own props',
                   'listeners/data' if w['data'] else '-', 'custom' if w['ce'] else '-')
            rows[key][0] += 1
            rows[key][1] += ob + o['prop']
            if only_anchor:
                drop[0] += 1
                drop[1] += ob + o['prop']
            if unmodified:
                drop[2] += 1
        print('| node kind | own props | data | custom element | wrappers | MB (object + props) |')
        print('|---|---|---|---|---|---|')
        for k, v in sorted(rows.items(), key=lambda kv: -kv[1][0]):
            print('| ' + ' | '.join(k) + f' | {v[0]} | {v[1] / MB:.3f} |')
        print(f'\n- unmodified (no own property, no data, not custom, no weak ref, not an anchor '
              f'with members): {drop[2]}; of them referenced only by their anchor: {drop[0]} '
              f'({drop[1] / MB:.3f} MB of JS object and props, plus the host side per wrapper)')
        rc = collections.Counter()
        for p, w in d['W'].items():
            o = byp.get(p)
            if o:
                src = []
                if o['ins'][0]:
                    src.append('prop')
                if o['ins'][1]:
                    src.append('array')
                if o['ins'][2]:
                    src.append('closure')
                if o['ins'][4]:
                    src.append('map')
                rc['+'.join(src) or 'none known'] += 1
        print('- wrappers referenced from JS by: ' + ', '.join(f'{k} {v}' for k, v in rc.most_common()))

    # header what-if
    print('\n### Object header what-if\n')
    for size in (40, 32):
        print(f'- objects at {size} B: {len(O) * (ob - size) / MB:.3f} MB less')


if __name__ == '__main__':
    for p in sys.argv[1:]:
        report(p)
