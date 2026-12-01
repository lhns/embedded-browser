"""variant.py <bind.rs> <dom|js|reflect><n>: adds n trivial Element getters (measurement only).

dom: facade rows (Read::Str over the Dom), js: Js rows with their own body, reflect: Attr rows.
"""
import re
import sys

p = sys.argv[1]
m = re.fullmatch(r"(dom|js|reflect)(\d+)", sys.argv[2])
kind, n = m.group(1), int(m.group(2))
s = open(p).read()
anchor = "    // ---- Element ----\n"
assert anchor in s
rows, fns = [], []
for k in range(n):
    if kind == "dom":
        rows.append(f'    Member::get(On::Element, c"probe{k}", Read::Str(|d, n| d.attr(n, "data-p{k}").unwrap_or_default())),\n')
    elif kind == "js":
        rows.append(f'    Member::get(On::Element, c"probe{k}", Read::Js(probe{k})),\n')
        fns.append(f'''
fn probe{k}<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {{
    let v = on_node(ctx, this, |d, n| d.attr(n, "data-p{k}"))?.flatten();
    string(ctx, v.as_deref().unwrap_or(""))
}}
''')
    else:
        rows.append(f'    Member::reflect(On::Element, c"probe{k}", "data-p{k}"),\n')
s = s.replace(anchor, anchor + "".join(rows), 1)
s += "".join(fns)
open(p, "w", newline=chr(10)).write(s)
