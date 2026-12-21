//! Body reloads from the compiled-code store (ADR 0018, j2-design section 21): a script of
//! [`FUNCTIONS`] functions compiled through an in-RAM [`BlobStore`] that pins, as a page
//! script with a store and a secret is; every body called once, then all evicted and called
//! again. The time that second pass takes over a pass with the bodies resident is the reload
//! time: store reads with their MAC checks, the parse and the allocations, nothing else.
//!
//! The bodies are shaped on the code census (docs/js/code-to-store.md): records of about
//! 600 B with about 18 atoms each that no other function uses, some tagged templates (held
//! by the page or not) and nested functions. No async function or generator, to stay
//! comparable with the baseline (they go once no frame is left, so they would change the figure).

use std::collections::HashMap;
use std::fmt::Write;
use std::rc::Rc;
use std::time::{Duration, Instant};

use embedded_browser::{BlobStore, Class, PinnedBlob, Put};
use rquickjs::Function;

use crate::{Engine, QuickJs};

/// Functions in the script; every one is evicted and read again.
pub const FUNCTIONS: usize = 600;
const SECRET: [u8; 32] = [0x5a; 32];

/// What one reload pass measured.
#[derive(Clone, Copy, Debug)]
pub struct Reload {
    /// Bodies read again after the eviction.
    pub bodies: u64,
    /// Record bytes those reads asked the store for.
    pub bytes: u64,
    /// The calls with every body resident.
    pub warm: Duration,
    /// The same calls after evicting every body.
    pub cold: Duration,
}

impl Reload {
    /// The reads' share: `cold - warm`.
    pub fn reload(&self) -> Duration {
        self.cold.saturating_sub(self.warm)
    }
}

/// An in-RAM store that pins, so the script's blob is kept there and read in checked ranges
/// as from a card, without the card's own I/O time.
#[derive(Default)]
struct RamStore(HashMap<String, Rc<Vec<u8>>>);

struct RamPin(Rc<Vec<u8>>);

impl PinnedBlob for RamPin {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> bool {
        let Some(start) = usize::try_from(offset).ok() else {
            return false;
        };
        match start
            .checked_add(buf.len())
            .and_then(|end| self.0.get(start..end))
        {
            Some(s) => {
                buf.copy_from_slice(s);
                true
            }
            None => false,
        }
    }
}

impl BlobStore for RamStore {
    fn get(&mut self, key: &str) -> Option<Vec<u8>> {
        self.0.get(key).map(|v| v.to_vec())
    }
    fn put(&mut self, key: &str, value: &[u8], _class: Class) -> Put {
        self.0.insert(key.into(), Rc::new(value.to_vec()));
        Put::Stored
    }
    fn remove(&mut self, key: &str) {
        self.0.remove(key);
    }
    fn pin(&mut self, key: &str) -> Option<Box<dyn PinnedBlob>> {
        let v = self.0.get(key)?.clone();
        Some(Box::new(RamPin(v)))
    }
}

/// The script: `FUNCTIONS` functions and `callAll(n)`, which calls each once.
pub fn source() -> String {
    let mut s = String::from(
        "var held = [];\n\
         function tag(s, a, b) { return s.length + s.raw.length; }\n\
         function keep(s, a, b) { held.push(s); return s.length; }\n",
    );
    for i in 0..FUNCTIONS {
        let (k, m) = (i % 29, i % 7 + 1);
        let _ = write!(
            s,
            "function f{i}(o, n) {{\n\
             \x20 var u{i}a = o.k{k}, u{i}b = o[\"q{i}x\"] | 0, u{i}c = \"t{i}-\" + n;\n\
             \x20 var r = {{ m{i}a: u{i}a, m{i}b: u{i}b + {i}, m{i}c: u{i}c, kind: o.kind }};\n\
             \x20 for (var j = 0; j < 3; j++) {{\n\
             \x20   if (o.flags & (1 << j)) r.m{i}b += o.vals[j] * {m};\n\
             \x20   else r.m{i}b -= j;\n\
             \x20 }}\n\
             \x20 switch (n % 4) {{\n\
             \x20   case 0: r.s{i}w = u{i}c.length; break;\n\
             \x20   case 1: r.s{i}x = Math.max(u{i}b, {i}); break;\n\
             \x20   case 2: r.s{i}y = String(u{i}a).slice(0, 3); break;\n\
             \x20   default: r.s{i}z = typeof u{i}a;\n\
             \x20 }}\n\
             \x20 if (o.mode === \"a{i}\") {{ r.e{i}a = o.x + o.y * {m}; r.e{i}b = (o.z || 0) - {i}; }}\n\
             \x20 else if (o.mode === \"b{i}\") {{ r.e{i}c = JSON.stringify(r.m{i}a); }}\n\
             \x20 else {{ r.e{i}d = [u{i}a, u{i}b].concat(o.vals).length; }}\n\
             \x20 r.v{i} = (u{i}b > {i} ? \"big\" : \"small\") + \"-\" + o.kind + \"/\" + (r.s{i}w || r.s{i}x || 0);\n\
             \x20 o.last{k} = r.v{i}.length > 3 ? r.v{i} : null;\n"
        );
        if i % 4 == 0 {
            let _ = write!(
                s,
                "  var g{i} = function (x) {{ return x + r.m{i}b * {m}; }};\n\
                 \x20 r.m{i}b = g{i}(n);\n"
            );
        }
        match i % 6 {
            0 => {
                let _ = writeln!(
                    s,
                    "  r.h{i} = keep`<div class=\"c{i}\">${{u{i}c}}</div><b>${{n}}</b>`;"
                );
            }
            3 => {
                let _ = writeln!(
                    s,
                    "  r.h{i} = tag`<li id=\"l{i}\">${{u{i}c}}</li><i>${{n}}</i>`;"
                );
            }
            _ => {}
        }
        let _ = write!(
            s,
            "  o.count = (o.count | 0) + 1;\n\
             \x20 return r.m{i}b + u{i}c.length + (r.h{i} ? 1 : 0);\n\
             }}\n"
        );
    }
    s.push_str("var F = [");
    for i in 0..FUNCTIONS {
        let _ = write!(s, "f{i},");
    }
    s.push_str(
        "];\n\
         function callAll(n) {\n\
         \x20 var o = { kind: \"k\", flags: 5, vals: [1, 2, 3], count: 0 }, s = 0;\n\
         \x20 for (var i = 0; i < F.length; i++) s += F[i](o, n + i);\n\
         \x20 return s;\n\
         }\n",
    );
    s
}

/// Compiles [`source`] through a fresh store, calls every function once, then `repeat`
/// times: a pass with the bodies resident and a pass after evicting all of them. Returns the
/// fastest of each.
pub fn run(e: &QuickJs, repeat: usize) -> Result<Reload, String> {
    let mut store = RamStore::default();
    let src = source();
    let p: *mut dyn BlobStore = &mut store;
    // SAFETY: the store outlives the call and nothing else uses it meanwhile.
    let script = unsafe { e.compile_stored(p, &SECRET, "reload.js", &src) }
        .map_err(|err| format!("compile: {err}"))?;
    e.run(script).map_err(|err| format!("run: {err}"))?;
    let stored = store
        .0
        .iter()
        .any(|(k, v)| k.starts_with("jsbc.") && v.len() > 1024);
    if !stored {
        return Err("the script's bytecode is not in the store".into());
    }
    let call = |n: i32| -> Result<Duration, String> {
        e.gc();
        e.context().with(|ctx| {
            let f: Function = ctx
                .globals()
                .get("callAll")
                .map_err(|err| err.to_string())?;
            let t = Instant::now();
            let r = f.call::<_, f64>((n,));
            let d = t.elapsed();
            r.map(|_| d)
                .map_err(|_| format!("callAll: {:?}", ctx.catch()))
        })
    };
    call(0)?;
    let mut out = Reload {
        bodies: u64::MAX,
        bytes: 0,
        warm: Duration::MAX,
        cold: Duration::MAX,
    };
    for n in 1..=repeat.max(1) as i32 {
        out.warm = out.warm.min(call(n)?);
        let evicted = e.evict(true);
        if evicted < FUNCTIONS {
            return Err(format!(
                "evicted {evicted} bodies, expected {FUNCTIONS} or more"
            ));
        }
        let before = e.lazy_stats();
        out.cold = out.cold.min(call(n)?);
        let after = e.lazy_stats();
        out.bodies = out.bodies.min(after.loads - before.loads);
        out.bytes = after.bytes_read - before.bytes_read;
    }
    if out.bodies < FUNCTIONS as u64 {
        return Err(format!(
            "{} bodies read again, expected {FUNCTIONS} or more",
            out.bodies
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Limits;

    #[test]
    fn every_body_is_read_again_from_the_store() {
        let e = QuickJs::new(&Limits {
            memory: 64 << 20,
            stack: 256 << 10,
            time: Some(Duration::from_secs(60)),
        })
        .unwrap();
        let m = run(&e, 2).unwrap();
        println!("{m:?}, reload {:?}", m.reload());
        // The functions, their nested ones, callAll and the two template tags.
        assert!(m.bodies > FUNCTIONS as u64, "{m:?}");
        // Records shaped on the census: several hundred bytes each.
        let per_body = m.bytes / m.bodies;
        assert!((300..1200).contains(&per_body), "{per_body} B per body");
    }
}
