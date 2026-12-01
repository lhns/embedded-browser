"""strip.py nomembers|engine: measurement only.

nomembers: the host with an empty member table. engine: the S3 board with QuickJS and one eval
but no host wired (the engine alone).
"""
import re
import sys

def edit(p, f):
    s = open(p).read()
    t = f(s)
    assert t != s, p
    open(p, "w", newline=chr(10)).write(t)

if sys.argv[1] == "nomembers":
    edit("crates/embedded-browser-js/src/host/bind.rs",
         lambda s: re.sub(r"pub\(crate\) const MEMBERS: &\[Member\] = &\[\n.*?\n\];", "pub(crate) const MEMBERS: &[Member] = &[];", s, flags=re.S))
else:
    def board(s):
        s = s.replace("let mut browser = js::with_scripts(browser);", "let mut browser = { js::engine_only(); browser };")
        return s.replace("    pub const PROBE_URL", """    pub fn engine_only() {
        use embedded_browser_js::{Engine, Limits, QuickJs};
        let e = QuickJs::new(&Limits::default()).expect("engine");
        println!("eb: js eval: {:?}", e.eval("e.js", "[1, 2, 3].map(n => n * 2).join()"));
    }

    pub const PROBE_URL""", 1)
    edit("boards/s3-qemu-browser/src/main.rs", board)
