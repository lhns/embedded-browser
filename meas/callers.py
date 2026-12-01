"""callers.py SYM... < objdump -d: the functions that call (or reference) each symbol."""
import re, sys
syms = set(sys.argv[1:]); cur = None; hits = {s: set() for s in syms}
for line in sys.stdin:
    m = re.match(r"^[0-9a-f]+ <(.+)>:$", line)
    if m: cur = m.group(1); continue
    for s in re.findall(r"<([^>+]+)(?:\+0x[0-9a-f]+)?>", line):
        if s in syms and cur != s: hits[s].add(cur)
for s in sorted(syms):
    print(f"{s}: {', '.join(sorted(hits[s])) or '-'}")
