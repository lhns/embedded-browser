"""Writes the synthetic pages of docs/js/budget-gap.md to target/gap/, for
`measure page-gap target/gap/<page>.html --page-heap-mb 64`:
- syn-*: 8 000 script-made nodes of one shape each (the first pass's shapes);
- sb-*: script-built boxes of many shapes (attached, styled, laid out), and pb-* the same
  trees parsed, for the script-built weights;
- tx-*: text shapes for the text terms (long blocks, long lines, glyphs), parsed and written
  by scripts;
- uw-*: text a script writes after the page is laid out (the write-time bound);
- fv-*: text fields' values and placeholders; wh-*: the write bound's holes;
- css-*: style sheets of 1 000 rules (selectors per rule, declarations, selector kinds), inline,
  linked, constructed and adopted, and cascade lists (docs/js/budget-gap.md, "Style sheets
  against their bytes")."""

import pathlib

N = 8000
SHAPES = {
    "etext": "for(var i=0;i<N;i++){c.appendChild(document.createTextNode(''))}",
    "wstext": "for(var i=0;i<N;i++){c.appendChild(document.createTextNode(' '))}",
    "prews": "c.style.whiteSpace='pre';"
    "for(var i=0;i<N;i++){c.appendChild(document.createTextNode(' '))}",
    "prenl": "c.style.whiteSpace='pre';"
    "for(var i=0;i<N;i++){c.appendChild(document.createTextNode(String.fromCharCode(10)))}",
    "spanempty": "for(var i=0;i<N/2;i++){var s=document.createElement('span');"
    "s.appendChild(document.createTextNode(''));c.appendChild(s)}",
    "flood": "for(var i=0;i<N;i++){c.appendChild(document.createTextNode(' node '+i))}",
    "flood1": "for(var i=0;i<N;i++){c.appendChild(document.createTextNode('x'))}",
    "floodset": "for(var i=0;i<N;i++){var t=document.createTextNode('');c.appendChild(t);"
    "t.data=' node '+i}",
    "blocktext": "for(var i=0;i<N/2;i++){var s=document.createElement('div');"
    "s.appendChild(document.createTextNode('Item '+i));c.appendChild(s)}",
    "clone": "var t=document.createElement('div');t.innerHTML='<div class=\"card x\" "
    "role=\"button\" tabindex=\"0\"><!--?lit$1$--><span class=\"name\">t</span></div>';"
    "for(var i=0;i<N/4;i++){c.appendChild(t.firstChild.cloneNode(true))}",
    "detached": "window.keep=document.createElement('div');(function(){"
    "for(var i=0;i<N;i++){keep.appendChild(document.createElement('div'))}})()",
}
# Script text in separate runs of one length, with and without word breaks.
for n in (1, 2, 4, 8, 16, 32, 64, 128, 256):
    SHAPES[f"run{n}"] = (
        f"var s='x'.repeat({n});for(var i=0;i<N;i++){{c.appendChild(document.createTextNode(s))}}"
    )
    SHAPES[f"words{n}"] = (
        f"var s='ab cd '.repeat({n}).slice(0,{n});"
        "for(var i=0;i<N;i++){c.appendChild(document.createTextNode(s))}"
    )
# Text next to text without wrappers: built in a detached element, then a copy of it shown
# (the original and its wrappers go).
for name, text in (("clonetext", "' node '+i"), ("clonetext1", "'x'"), ("cloneempty", "''"),
                   ("clonews", "' '")):
    SHAPES[name] = (
        "(function(){var d=document.createElement('div');for(var i=0;i<N;i++)"
        f"{{d.appendChild(document.createTextNode({text}))}}c.appendChild(d.cloneNode(true))}})()"
    )
# Detached elements at slab sizes either side of a doubling, with attributes, nested, and
# with every wrapper kept.
for n in (4200, 8300):
    SHAPES[f"detached{n}"] = (
        "window.keep=document.createElement('div');(function(){"
        f"for(var i=0;i<{n};i++){{keep.appendChild(document.createElement('div'))}}}})()"
    )
SHAPES["detattr"] = (
    "window.keep=document.createElement('div');(function(){for(var i=0;i<N;i++){"
    "var d=document.createElement('div');d.className='card item';d.id='d'+i;keep.appendChild(d)}})()"
)
SHAPES["dettree"] = (
    "window.keep=document.createElement('div');(function(){for(var i=0;i<N/2;i++){"
    "var d=document.createElement('div');d.appendChild(document.createElement('span'));"
    "keep.appendChild(d)}})()"
)
SHAPES["detwrap"] = (
    "window.keep=[];for(var i=0;i<N;i++){keep.push(document.createElement('div'))}"
)
# Text nodes next to each other under `display: none`, and in elements of their own with
# comments between (a template library's markers).
SHAPES["hiddenflood"] = (
    "c.style.display='none';for(var i=0;i<N;i++){c.appendChild(document.createTextNode(' node '+i))}"
)
SHAPES["marked"] = (
    "for(var i=0;i<N/4;i++){var d=document.createElement('div');"
    "d.appendChild(document.createComment('?lit$1$'));d.appendChild(document.createTextNode('a'+i));"
    "d.appendChild(document.createComment(''));c.appendChild(d)}"
)
SHAPES["marked2"] = (
    "for(var i=0;i<N/5;i++){var d=document.createElement('div');"
    "d.appendChild(document.createComment('?lit$1$'));d.appendChild(document.createTextNode('a'+i));"
    "d.appendChild(document.createComment('?lit$1$'));d.appendChild(document.createTextNode('b'+i));"
    "c.appendChild(d)}"
)


def page(head, js):
    return (
        f"<!doctype html><html><head><title>s</title>{head}</head><body><div id=c></div><script>"
        f'var c=document.getElementById("c");var N={N};{js}</script></body></html>'
    )


# Script-built trees: the same markup built by `innerHTML` on a connected element (`sb-`), by
# DOM calls or template clones where the shape says so (`sbd-`, `sbt-`), and parsed (`pb-`).
CSS = {
    "flex": "<style>#c{display:flex;flex-wrap:wrap}</style>",
    "grid": "<style>#c{display:grid;grid-template-columns:repeat(8,1fr)}</style>",
    "iblock": "<style>a{display:inline-block;width:90px}</style>",
    "pseudo": "<style>p::before{content:'> '}p::after{content:' <'}</style>",
    "csstable": "<style>.r{display:table-row}.k{display:table-cell}#c{display:table}</style>",
    "cardcss": "<style>.card{display:flex;align-items:center;padding:4px;border:1px solid #ccc;"
    "border-radius:4px;margin:2px}.name{flex:1;font-weight:bold}.state{color:#666}</style>",
}
TREES = {
    # (markup of one item, items, css)
    "div": ("<div></div>", N, ""),
    "divtext": ("<div>Item {i}</div>", N // 2, ""),
    "span": ("<span>w{i}</span> ", N // 2, ""),
    "nested": ("<div><div><div><span>x{i}</span></div></div></div>", N // 5, ""),
    "nestedempty": ("<div><div><div></div></div></div>", N // 3, ""),
    "li": ("<li>item {i}</li>", N // 2, ""),
    "table": ("<tr><td>{i}</td><td>cell b</td><td>cell c</td></tr>", N // 7, ""),
    "flex": ("<div>c{i}</div>", N // 2, "flex"),
    "flexempty": ("<div></div>", N, "flex"),
    "grid": ("<div>g{i}</div>", N // 2, "grid"),
    "iblock": ("<a href='#{i}'>link {i}</a>", N // 2, "iblock"),
    "form": ("<fieldset><label>f{i}</label><input value='v{i}'><button>b</button></fieldset>",
             N // 7, ""),
    "input": ("<input value='v{i}'>", N, ""),
    "button": ("<button>b{i}</button>", N // 2, ""),
    "details": ("<details open><summary>s{i}</summary>body {i}</details>", N // 4, ""),
    "attrs": ("<div class='card item x{i}' id='d{i}' role='button' tabindex='0' "
              "data-entity='light.bed_{i}'></div>", N, ""),
    "styled": ("<div style='color:#123;margin:2px 4px;padding:1px;border:1px solid red'></div>",
               N, ""),
    "pseudo": ("<p>row {i}</p>", N // 2, "pseudo"),
    "csstable": ("<div class=r><span class=k>{i}</span><span class=k>b</span></div>", N // 5,
                 "csstable"),
    "card": ("<div class='card'><!--?lit$1$--><span class='icon'></span><span class='name'>"
             "Light {i}</span><span class='state'>on</span><!----></div>", N // 9, "cardcss"),
    "p": ("<p>Paragraph {i}: a sentence of moderate length that wraps once maybe.</p>", N // 2, ""),
    "h": ("<h3>Heading {i}</h3><p>Text <a href='#{i}'>link</a> and <b>bold</b>.</p>", N // 9, ""),
    "svgless": ("<div><div><span></span></div><div><span>v</span></div></div>", N // 6, ""),
}
GEN = {}
for name, (item, n, css) in TREES.items():
    head = CSS.get(css, "")
    wrap = ("<table><tbody>", "</tbody></table>") if name == "table" else (
        ("<ul>", "</ul>") if name == "li" else ("", ""))
    markup = "".join(item.format(i=i) for i in range(n))
    GEN[f"pb-{name}"] = (
        f"<!doctype html><html><head><title>s</title>{head}</head><body><div id=c>{wrap[0]}"
        f"{markup}{wrap[1]}</div></body></html>"
    )
    js_item = item.replace("\\", "\\\\").replace("'", "\\'").replace("{i}", "'+i+'")
    # The container the items go in (a table's body, a list), and a parse in a detached `div`
    # whose items are moved there: `innerHTML` refuses more than 10 000 nodes at once.
    pre = (f"var into=c;if('{wrap[0]}'){{c.innerHTML='{wrap[0]}{wrap[1]}';into=c.firstChild;"
           "if(into.firstChild)into=into.firstChild}"
           f"function parse(s){{var t=document.createElement('div');t.innerHTML='{wrap[0]}'+s+'{wrap[1]}';"
           f"var f=t;if('{wrap[0]}'){{f=t.firstChild;if(f.firstChild&&'{name}'=='table')f=f.firstChild}}"
           "return f}")
    # Parsed in chunks of 200 items, moved into the page.
    GEN[f"sb-{name}"] = page(
        head,
        pre + f"for(var i=0;i<{n};){{var h=[];for(var j=0;j<200&&i<{n};j++,i++){{h.push('{js_item}')}}"
        "var f=parse(h.join(''));while(f.firstChild){into.appendChild(f.firstChild)}}",
    )
    # One item parsed once, cloned per item (what UI libraries do with a template).
    one = js_item.replace("'+i+'", "0")
    GEN[f"sbt-{name}"] = page(
        head,
        pre + f"var f=parse('{one}');for(var i=0;i<{n};i++){{"
        "for(var k=f.firstChild;k;k=k.nextSibling){into.appendChild(k.cloneNode(true))}}",
    )
# Built by DOM calls, one node at a time.
GEN["sbd-div"] = page("", "for(var i=0;i<N;i++){c.appendChild(document.createElement('div'))}")
GEN["sbd-divtext"] = page(
    "", "for(var i=0;i<N/2;i++){var d=document.createElement('div');"
    "d.textContent='Item '+i;c.appendChild(d)}")
GEN["sbd-spanclass"] = page(
    "", "for(var i=0;i<N/2;i++){var d=document.createElement('span');d.className='a b';"
    "d.setAttribute('data-k','v'+i);d.textContent='w'+i;c.appendChild(d)}")
GEN["sbd-style"] = page(
    "", "for(var i=0;i<N;i++){var d=document.createElement('div');d.style.color='red';"
    "d.style.margin='2px';c.appendChild(d)}")
GEN["sbd-table"] = page(
    "", "var t=document.createElement('table');c.appendChild(t);for(var i=0;i<N/7;i++){"
    "var r=t.insertRow?t.insertRow():t.appendChild(document.createElement('tr'));"
    "for(var j=0;j<3;j++){var d=document.createElement('td');d.textContent='c'+j;"
    "r.appendChild(d)}}")
GEN["sbd-input"] = page(
    "", "for(var i=0;i<N;i++){var d=document.createElement('input');d.value='v'+i;"
    "c.appendChild(d)}")
GEN["sbd-moved"] = page(
    "", "var a=document.createElement('div');for(var i=0;i<N/2;i++){var d=document.createElement('div');"
    "d.textContent='m'+i;a.appendChild(d)}c.appendChild(a);var b=document.createElement('div');"
    "c.appendChild(b);while(a.firstChild){b.appendChild(a.firstChild)}")

# Node wrappers: the same detached tree with and without a wrapper per node (`wa-` against
# `wb-`), at counts either side of the host's map and list growth steps.
for n in (1000, 1700, 3500, 7000, 14000):
    build = (f"window.t=document.createElement('div');for(var j=0;j<{n};j+=500){{"
             "var d=document.createElement('div');d.innerHTML='<i></i>'.repeat(Math.min(500,"
             f"{n}-j));t.appendChild(d)}}")
    GEN[f"wa-{n}"] = page("", build)
    GEN[f"wb-{n}"] = page("", build + "for(var d=t.firstChild;d;d=d.nextSibling){"
                          "for(var k=d.firstChild;k;k=k.nextSibling){}}")

# Trees in shadow roots (builds with Shadow DOM): a sheet shared by adoption, a `<style>` per
# root, nested hosts, slotted light children, and template clones (`importNode`).
SHEET = ("var sh=new CSSStyleSheet();sh.replaceSync('.card{display:flex;padding:4px;border:1px solid #ccc}"
         ".name{flex:1;font-weight:bold}.state{color:#666}');")
CARD = ("<div class=card><!--?lit$1$--><span class=icon></span><span class=name>Light '+i+'</span>"
        "<span class=state>on</span><!----></div>")
SHADOW = {
    "sh-adopt": SHEET + "for(var i=0;i<N/8;i++){var h=document.createElement('x-card');c.appendChild(h);"
    f"var r=h.attachShadow({{mode:'open'}});r.adoptedStyleSheets=[sh];r.innerHTML='{CARD}'}}",
    "sh-style": "for(var i=0;i<N/9;i++){var h=document.createElement('x-card');c.appendChild(h);"
    "var r=h.attachShadow({mode:'open'});r.innerHTML='<style>.card{display:flex;padding:4px}"
    f".name{{flex:1}}</style>{CARD}'}}",
    "sh-nested": SHEET + "for(var i=0;i<N/12;i++){var h=document.createElement('x-row');c.appendChild(h);"
    "var r=h.attachShadow({mode:'open'});r.adoptedStyleSheets=[sh];var k=document.createElement('x-card');"
    f"r.appendChild(k);var q=k.attachShadow({{mode:'open'}});q.adoptedStyleSheets=[sh];q.innerHTML='{CARD}'}}",
    "sh-slot": SHEET + "for(var i=0;i<N/8;i++){var h=document.createElement('x-card');c.appendChild(h);"
    "h.innerHTML='<span>Light '+i+'</span>';var r=h.attachShadow({mode:'open'});r.adoptedStyleSheets=[sh];"
    "r.innerHTML='<div class=card><span class=icon></span><slot></slot><span class=state>on</span></div>'}",
    "sh-template": SHEET + "var t=document.createElement('template');t.innerHTML='" + CARD.replace("'+i+'", "0")
    + "';for(var i=0;i<N/8;i++){var h=document.createElement('x-card');c.appendChild(h);"
    "var r=h.attachShadow({mode:'open'});r.adoptedStyleSheets=[sh];r.appendChild(document.importNode(t.content,true))}",
    "sh-clone": "var t=document.createElement('template');t.innerHTML='<div class=\"card x\" "
    "role=\"button\" tabindex=\"0\"><!--?lit$1$--><span class=\"name\">t</span></div>';"
    "for(var i=0;i<N/4;i++){c.appendChild(document.importNode(t.content,true))}",
}
for name, js in SHADOW.items():
    GEN[name] = page("", js)

# Anonymous blocks: runs of text that Blitz wraps one by one, between empty `div`s, between
# hidden elements (an inline container keeps them in one layout; with a block-level child or in
# a flex or grid container each run is its own block), made by calls, cloned, and parsed.
HIDE = "var h=document.createElement('span');h.style.display='none';h.textContent='x';"
ANON = {
    "an-divs": "for(var i=0;i<N/2;i++){c.appendChild(document.createTextNode('run '+i));"
    "c.appendChild(document.createElement('div'))}",
    "an-hidden": f"for(var i=0;i<N/3;i++){{c.appendChild(document.createTextNode('run '+i));{HIDE}"
    "c.appendChild(h)}",
    "an-hiddenattr": "for(var i=0;i<N/3;i++){c.appendChild(document.createTextNode('run '+i));"
    "var h=document.createElement('b');h.hidden=true;h.textContent='x';c.appendChild(h)}",
    "an-hiddenblock": f"for(var i=0;i<N/3;i++){{c.appendChild(document.createTextNode('run '+i));{HIDE}"
    "c.appendChild(h)}c.appendChild(document.createElement('div'))",
    "an-flex": f"c.style.display='flex';c.style.flexWrap='wrap';for(var i=0;i<N/3;i++){{"
    f"c.appendChild(document.createTextNode('run '+i));{HIDE}c.appendChild(h)}}",
    "an-flexitems": "c.style.display='flex';c.style.flexWrap='wrap';for(var i=0;i<N/3;i++){"
    "c.appendChild(document.createTextNode('run '+i));var s=document.createElement('span');"
    "s.textContent='i';c.appendChild(s)}",
    "an-grid": f"c.style.display='grid';for(var i=0;i<N/3;i++){{"
    f"c.appendChild(document.createTextNode('run '+i));{HIDE}c.appendChild(h)}}",
}
for name, js in ANON.items():
    GEN[name] = page("", js)
    # Built in a detached element, then copies shown (their wrappers go).
    GEN[name + "-clone"] = page("", "var c0=c;c=document.createElement('div');" + js
                                + ";c0.style.cssText=c.style.cssText;while(c.firstChild){"
                                "c0.appendChild(c.firstChild.cloneNode(true));c.removeChild(c.firstChild)}")
GEN["an-parsed"] = ("<!doctype html><html><head><title>s</title></head><body><div id=c>"
                    + "".join(f"run {i}<span style=display:none>x</span>" for i in range(N // 3))
                    + "<div></div></div></body></html>")
GEN["an-parsedflex"] = ("<!doctype html><html><head><title>s</title></head><body>"
                        "<div id=c style='display:flex;flex-wrap:wrap'>"
                        + "".join(f"run {i}<span style=display:none>x</span>" for i in range(N // 3))
                        + "</div></body></html>")

# Text: parsed and written, in one block, in many, without breaks.
LOG = "".join(f"{i:06} INFO worker-{i % 16} request handled in {i % 97} ms\n" for i in range(4000))
LINE = "The quick brown fox jumps over the lazy dog while the farmer waves from the field. "
TEXT = {
    "tx-p1k": f"<p>{(LINE * 13)[:1024]}</p>",
    "tx-p16k": f"<div>{(LINE * 200)[:16384]}</div>",
    "tx-pre11k": f"<pre>{LOG[:11 * 1024]}</pre>",
    "tx-nowrap64k": f"<div style='white-space:nowrap'>{(LINE * 800)[:65536]}</div>",
    "tx-word64k": f"<div>{'x' * 65536}</div>",
    "tx-pre4x64k": "<pre>" + "\n".join("y" * 65536 for _ in range(4)) + "</pre>",
    "tx-wide": f"<div style='width:200000px'>{(LINE * 800)[:66000]}</div>",
    "tx-alpha20": "".join(f"<p style='font-size:{8 + s}px'>abcdefghijklmnopqrstuvwxyz"
                          "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789</p>" for s in range(20)),
    "tx-tiny": f"<div style='font-size:4px'>{(LINE * 60)}</div>",
    "tx-utf": "<p>" + "".join(chr(0x4E00 + i) for i in range(3000)) + "</p>",
}
# Raster: text at one size, in amounts up to more than a screen holds.
for px in (4, 8, 14, 24, 48):
    for kb in (1, 8, 32):
        TEXT[f"tx-px{px}-{kb}k"] = f"<div style='font-size:{px}px'>{(LINE * 400)[:kb * 1024]}</div>"
for name, body in TEXT.items():
    GEN[name] = f"<!doctype html><html><head><title>s</title></head><body>{body}</body></html>"
# The same text written by a script into the laid-out page: in one write, in many, on a timer
# after the first layout, and then JS bytes that fill what the scripts' room allows.
FILL = ("var junk=[];function fill(){try{for(var k=0;k<4000;k++){junk.push(new Array(256).fill(k))}}"
        "catch(e){}}")
UW = {
    "uw-word64k": "c.textContent='x'.repeat(65536)",
    "uw-word256k": "c.textContent='x'.repeat(262144)",
    "uw-nowrap64k": f"c.style.whiteSpace='nowrap';c.textContent={LINE!r}.repeat(800).slice(0,65536)",
    "uw-p16k": f"c.textContent={LINE!r}.repeat(200).slice(0,16384)",
    "uw-runs": "for(var i=0;i<64;i++){c.appendChild(document.createTextNode('y'.repeat(4096)))}",
    "uw-glyphs": "var s='';for(var i=0;i<3000;i++){s+=String.fromCharCode(0x4E00+i)}c.textContent=s",
    "uw-sizes": "for(var s=0;s<40;s++){var p=document.createElement('p');p.style.fontSize=(8+s)+'px';"
    "p.textContent='abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789';c.appendChild(p)}",
    "uw-set": "var t=document.createTextNode('');c.appendChild(t);t.data='z'.repeat(131072)",
    "uw-inner": "c.innerHTML='<p>'+'w'.repeat(131072)+'</p>'",
}
for name, js in UW.items():
    GEN[name] = page("", f"{FILL}c.textContent='start';setTimeout(function(){{{js};fill()}},50)")
    GEN[name + "-now"] = page("", f"{js}")
# Text fields' values and placeholders, which their editors lay out apart from the tree
# (`fv-`): parsed, set by a script after the first layout, and many fields.
WORD = "x" * 65536
GEN["fv-value64k"] = f"<!doctype html><html><body><input value={WORD}></body></html>"
GEN["fv-placeholder64k"] = f"<!doctype html><html><body><input placeholder={WORD}></body></html>"
GEN["fv-textarea64k"] = f"<!doctype html><html><body><textarea>{(LINE * 800)[:65536]}</textarea></body></html>"
GEN["fv-set64k"] = page("<style>input{display:block}</style>",
                        "var f=document.createElement('input');c.appendChild(f);"
                        "setTimeout(function(){f.value='x'.repeat(65536)},50)")
GEN["fv-fields400"] = page("", "for(var i=0;i<400;i++){var f=document.createElement('input');"
                           "f.value='x'.repeat(4096);c.appendChild(f)}")
# Eight script-made fields of 16 KB: on 2026-12-08 their paint peaked at 17.5 MB against 8.6 MB
# held (eng-defect-paint-scratch); the long-line and field weights since cover it.
GEN["fv-eight16k"] = page("", "for(var i=0;i<8;i++){var f=document.createElement('input');"
                          "f.value='x'.repeat(16384);c.appendChild(f)}")
# The write bound's holes from the #151 review (`wh-`): text written while hidden and then
# shown, connected text moved into another block, a removal of hidden and nested text before
# a write, and a fragment's text nodes joining into one line.
GEN["wh-hidden"] = page("", "var h=document.createElement('div');h.style.display='none';c.appendChild(h);"
                        "setTimeout(function(){h.textContent='x'.repeat(65536);h.style.display=''},50)")
GEN["wh-move"] = page("", "var a=document.createElement('div'),b=document.createElement('div');"
                      "a.textContent='x'.repeat(32768);b.textContent='y '.repeat(16384);"
                      "c.appendChild(a);c.appendChild(b);"
                      "setTimeout(function(){b.appendChild(a.firstChild)},50)")
GEN["wh-remove"] = page("", "c.innerHTML='a '.repeat(8192)+'<span style=display:none>'+'b '.repeat(16384)"
                        "+'</span><div>'+'c '.repeat(12288)+'</div>';"
                        "setTimeout(function(){c.removeChild(c.children[1]);c.removeChild(c.children[0]);"
                        "c.appendChild(document.createTextNode('e '.repeat(28672)))},50)")
GEN["wh-fragment"] = page("", "c.textContent='start';setTimeout(function(){"
                          "var f=document.createDocumentFragment();"
                          "for(var i=0;i<64;i++){f.appendChild(document.createTextNode('z'.repeat(200)))}"
                          "c.appendChild(f)},50)")

# Style sheets (`css-`): 1 000 rules of one shape each, beside 200 paragraphs.
PROPS = ["color:#{h}", "width:{n}px", "height:{n}px", "min-width:{n}px", "max-width:{n}px",
         "padding-top:{n}px", "padding-left:{n}px", "margin-top:{n}px", "margin-bottom:{n}px",
         "opacity:0.{n}", "z-index:{n}", "left:{n}px"]
SEL = {"cls": ".k{i}_{s}", "attr": "[data-k{i}_{s}]", "cmp": ".k{i}_{s} > span:hover"}


def sheet(sels, decls, kind="cls", short=False):
    def rule(i):
        sel = ",".join(SEL[kind].format(i=i, s=s) for s in range(sels))
        if short:
            body = f"margin:{i % 7}px {i % 5}px;border-left:1px solid #{i * 7 % 4096:03x}"
        else:
            body = ";".join(PROPS[j].format(n=(i + j) % 97, h=f"{(i * 7 + j) % 4096:03x}")
                            for j in range(decls))
        return sel + "{" + body + "}"
    return "\n".join(rule(i) for i in range(1000))


PARAS = "".join(f"<p>Paragraph {i}</p>" for i in range(200))
SHEETS = {"s1-d1": sheet(1, 1), "s8-d1": sheet(8, 1), "s1-d12": sheet(1, 12),
          "s2-attr": sheet(2, 4, "attr"), "s2-cmp": sheet(2, 4, "cmp"), "s2-short": sheet(2, 0, short=True)}
LINKED = {}
for name, css in SHEETS.items():
    GEN[f"css-{name}"] = f"<!doctype html><html><head><title>s</title><style>{css}</style></head><body>{PARAS}</body></html>"
    LINKED[f"css-{name}"] = css
    GEN[f"css-link-{name}"] = (f"<!doctype html><html><head><title>s</title><link rel=stylesheet href=css-{name}.css>"
                               f"</head><body>{PARAS}</body></html>")
# Constructed: the same sheets built by a script (no copy of their text in the page).
JS_SHEET = """function sheet(sels,decls,kind,short){var P=['color:#{h}','width:{n}px','height:{n}px',
'min-width:{n}px','max-width:{n}px','padding-top:{n}px','padding-left:{n}px','margin-top:{n}px',
'margin-bottom:{n}px','opacity:0.{n}','z-index:{n}','left:{n}px'];
var S={cls:'.k{i}_{s}',attr:'[data-k{i}_{s}]',cmp:'.k{i}_{s} > span:hover'};
function hex(v){return ('00'+v.toString(16)).slice(-3)}var out=[];for(var i=0;i<1000;i++){var sel=[];
for(var s=0;s<sels;s++)sel.push(S[kind].replace('{i}',i).replace('{s}',s));var body;
if(short)body='margin:'+(i%7)+'px '+(i%5)+'px;border-left:1px solid #'+hex(i*7%4096);else{var d=[];
for(var j=0;j<decls;j++)d.push(P[j].replace('{n}',(i+j)%97).replace('{h}',hex((i*7+j)%4096)));
body=d.join(';')}out.push(sel.join(',')+'{'+body+'}')}return out.join(' ')}""".replace("\n", "")
ARGS = {"s1-d1": "1,1,'cls',0", "s8-d1": "8,1,'cls',0", "s1-d12": "1,12,'cls',0",
        "s2-attr": "2,4,'attr',0", "s2-cmp": "2,4,'cmp',0", "s2-short": "2,0,'cls',1"}
for name, args in ARGS.items():
    make = (JS_SHEET + f"var s=new CSSStyleSheet();s.replaceSync(sheet({args}));window.keep=s;"
            "var r=c.attachShadow({mode:'open'});")
    GEN[f"css-made-{name}"] = page("", make)
    GEN[f"css-adopt-{name}"] = page("", make + "r.adoptedStyleSheets=[s];")
# Sheets that come late: a `<link>` a script adds, and a `<style>` a script fills (its sheet is
# charged at the write since 2026-12-31; before, only its text: docs/js/budget-gap.md).
GEN["css-late-link"] = page("", "setTimeout(function(){var l=document.createElement('link');l.rel='stylesheet';"
                             "l.href='css-s2-short.css';document.head.appendChild(l)},100)")
GEN["css-late-style"] = page("", JS_SHEET + "setTimeout(function(){var s=document.createElement('style');"
                              "s.textContent=sheet(2,0,'cls',1);document.head.appendChild(s)},100)")
# 300 shadow roots with one `<style>` of the same 200 rules: the engine shares the sheet, each
# root holds more beside it.
GEN["css-shadow-same"] = page("", "var C='';for(var i=0;i<200;i++)C+='.k'+i+'{color:red;margin:'+(i%7)+'px}';"
                               "for(var i=0;i<300;i++){var h=document.createElement('div');c.appendChild(h);"
                               "var r=h.attachShadow({mode:'open'});var s=document.createElement('style');"
                               "s.textContent=C;r.appendChild(s)}")
# 200 shadow roots, each its own list of a one-rule sheet, beside a shared sheet of 100 rules.
GEN["css-lists"] = page("", "var b=new CSSStyleSheet();var t='';for(var i=0;i<100;i++)t+='.b'+i+'{color:red}';"
                        "b.replaceSync(t);window.keep=[b];for(var i=0;i<200;i++){var s=new CSSStyleSheet();"
                        "s.replaceSync('.t'+i+'{color:blue}');keep.push(s);var h=document.createElement('x-h');"
                        "c.appendChild(h);h.attachShadow({mode:'open'}).adoptedStyleSheets=[b,s]}")

# Shadow roots and detached text (docs/js/budget-gap.md, "Shadow roots and detached text"): hosts
# with a root of one element (an adopted shared sheet, and none), and the same element as the
# host's light child; detached comments and text nodes. Counts either side of a slab doubling.
for n in (4200, 8300):
    loop = (f"(function(){{for(var i=0;i<{n // 4};i++){{var h=document.createElement('x-h');"
            "c.appendChild(h);")
    GEN[f"sh-root-{n}"] = page("", "var sh=new CSSStyleSheet();sh.replaceSync('.card{display:flex}');" + loop
                               + "var r=h.attachShadow({mode:'open'});r.adoptedStyleSheets=[sh];"
                               "r.appendChild(document.createElement('span'))}})()")
    GEN[f"sh-rootn-{n}"] = page("", loop + "var r=h.attachShadow({mode:'open'});"
                                "r.appendChild(document.createElement('span'))}})()")
    GEN[f"syn-dcmt-{n}"] = page("", f"window.k=document.createElement('div');(function(){{for(var i=0;i<{n};i++)"
                                "k.appendChild(document.createComment('?lit$123456789$'))})()")
    GEN[f"syn-dtxt-{n}"] = page("", f"window.k=document.createElement('div');(function(){{for(var i=0;i<{n};i++)"
                                "k.appendChild(document.createTextNode(String.fromCharCode(10)+'  '))})()")
# A template cache as a template library keeps one: markers, whitespace and elements.
GEN["syn-tplcache"] = page("", "window.keep=[];(function(){for(var i=0;i<1000;i++){var t=document.createElement("
                           "'template');t.innerHTML='<div class=card>\\n  <!--?lit$1$-->\\n  <span class=name>"
                           "<!--?lit$2$--></span>\\n  <!---->\\n</div>\\n';keep.push(t)}})()")

# Thin-margin shapes of the same refit: 300 roots each adopting the same 30 shared sheets; 300 roots
# with one `<style>` each and no adoption; detached comments of 9 to 16 B with a few multi-KB texts.
GEN["sh-manyadopt"] = page("", "var ss=[];for(var j=0;j<30;j++){var q=new CSSStyleSheet();"
                           "q.replaceSync('.c'+j+'{display:flex;padding:'+j+'px}.n'+j+'{color:#'+(100+j)+'}');ss.push(q)}"
                           "for(var i=0;i<300;i++){var h=document.createElement('x-h');c.appendChild(h);"
                           "var r=h.attachShadow({mode:'open'});r.adoptedStyleSheets=ss;"
                           "r.appendChild(document.createElement('span'))}")
GEN["sh-onestyle"] = page("", "for(var i=0;i<300;i++){var h=document.createElement('x-h');c.appendChild(h);"
                          "var r=h.attachShadow({mode:'open'});r.innerHTML='<style>.card{display:flex}</style>"
                          "<span></span>'}")
GEN["syn-dcmt-mix"] = page("", "window.k=document.createElement('div');(function(){for(var i=0;i<4200;i++)"
                           "k.appendChild(document.createComment('?lit$'.padEnd(9+i%8,String(i))));"
                           "for(var j=0;j<50;j++)k.appendChild(document.createTextNode('t'.repeat(2048+64*j)))})()")

out = pathlib.Path("target/gap")
out.mkdir(parents=True, exist_ok=True)
for name, css in LINKED.items():
    (out / f"{name}.css").write_text(css, newline="")
for name, js in SHAPES.items():
    (out / f"syn-{name}.html").write_text(
        "<!doctype html><html><head><title>s</title></head><body><div id=c></div><script>"
        f'var c=document.getElementById("c");var N={N};{js}</script></body></html>',
        newline="",
    )
for name, html in GEN.items():
    (out / f"{name}.html").write_text(html, encoding="utf-8", newline="")
