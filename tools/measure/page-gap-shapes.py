"""Writes the synthetic pages of docs/js/budget-gap.md to target/gap/: 8 000 script-made nodes
of one shape each, for `measure page-gap target/gap/syn-<shape>.html --page-heap-mb 64`."""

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
    "clone": "var t=document.createElement('template');t.innerHTML='<div class=\"card x\" "
    "role=\"button\" tabindex=\"0\"><!--?lit$1$--><span class=\"name\">t</span></div>';"
    "for(var i=0;i<N/4;i++){c.appendChild(document.importNode(t.content,true))}",
    "detached": "window.keep=document.createElement('div');(function(){"
    "for(var i=0;i<N;i++){keep.appendChild(document.createElement('div'))}})()",
}

out = pathlib.Path("target/gap")
out.mkdir(parents=True, exist_ok=True)
for name, js in SHAPES.items():
    (out / f"syn-{name}.html").write_text(
        "<!doctype html><html><head><title>s</title></head><body><div id=c></div><script>"
        f'var c=document.getElementById("c");var N={N};{js}</script></body></html>',
        newline="",
    )
