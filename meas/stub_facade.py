"""stub_facade.py <dom.rs>: measurement only. Stubs the Dom methods the probe does not call."""
import re, sys
KEEP = {"document", "body", "kind", "tag", "parent", "text", "attr", "set_attr",
        "inner_html", "set_inner_html", "query_selector"}
p = sys.argv[1]
lines = open(p).read().split("\n")
start = lines.index("impl Dom for DomFacade<'_> {")
out, i = lines[:start + 1], start + 1
while lines[i] != "}":
    m = re.match(r"    fn (\w+)", lines[i])
    if m and m.group(1) not in KEEP:
        # signature may span lines; it ends at the line ending with "{"
        while not lines[i].endswith("{"):
            out.append(lines[i]); i += 1
        out.append(lines[i]); i += 1
        while lines[i] != "    }":
            i += 1
        out.append("        unimplemented!()")
        out.append(lines[i]); i += 1
    else:
        out.append(lines[i]); i += 1
out += lines[i:]
open(p, "w", newline="\n").write("\n".join(out))
