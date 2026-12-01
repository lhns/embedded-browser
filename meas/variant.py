"""variant.py <bind.rs> <own|reflect><n>: adds n trivial Element members (measurement only)."""
import sys
import re
p = sys.argv[1]
m = re.fullmatch(r"(own|reflect)(\d+)", sys.argv[2])
kind, n = m.group(1), int(m.group(2))
s = open(p).read()
anchor = "        // ---- Element ----\n"
rows, fns = [], []
for k in range(n):
    if kind == "own":
        rows.append(f'        Member::get(On::Element, c"probe{k}", probe{k}),\n')
        fns.append(f'''
fn probe{k}<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {{
    let v = match node_of(this)? {{
        Some(n) => dom(ctx, |cx| cx.dom.attr(n, "data-p{k}"))?,
        None => None,
    }};
    string(ctx, v.as_deref().unwrap_or(""))
}}
''')
    else:
        rows.append(f'        Member::reflect(On::Element, c"probe{k}", "data-p{k}"),\n')
s = s.replace(anchor, anchor + "".join(rows), 1)
s += "".join(fns)
open(p, "w", newline=chr(10)).write(s)
