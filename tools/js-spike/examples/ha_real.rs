//! Home Assistant's real frontend, executed code only (docs/js/home-assistant-real.md).
//!
//! ```sh
//! cargo run --release -p js-spike --example ha_real -- code <dir> <list>   # x86_64
//! cargo build --release -p js-spike --example ha_real --target wasm32-wasip1
//! node tools/js-spike/ha/wasi.mjs <ha_real.wasm> <dir> code /d /d/list.txt  # 32-bit
//! cargo run --release -p js-spike --example ha_real -- empty <n>
//! ```
//!
//! `code` compiles each listed chunk as a module, writes it as stripped bytecode, loads every
//! blob back into one runtime and prints QuickJS's own counts (the delta of `JSMemoryUsage`).
//! Run it on the chunks as shipped and on the "executed only" chunks (`stub.mjs`: every
//! function Chrome never ran gets an empty body) to split what the executed code costs.
//! `empty` measures what one never-run function still costs once its body is empty, which
//! bounds what a lazy-instantiation fork would keep per function.

use std::path::Path;

use rquickjs::{Context, Module, Runtime, module::WriteOptions, qjs};

fn usage(rt: &Runtime) -> qjs::JSMemoryUsage {
    rt.memory_usage()
}

fn delta(a: &qjs::JSMemoryUsage, b: &qjs::JSMemoryUsage) {
    macro_rules! row {
        ($($f:ident),*) => { $( println!("  {:<26} {:>12}", stringify!($f), b.$f - a.$f); )* };
    }
    row!(
        malloc_size,
        memory_used_size,
        atom_count,
        atom_size,
        str_count,
        str_size,
        obj_count,
        obj_size,
        prop_count,
        prop_size,
        shape_count,
        shape_size,
        js_func_count,
        js_func_size,
        js_func_code_size,
        js_func_pc2line_count,
        js_func_pc2line_size,
        array_count,
        fast_array_count,
        fast_array_elements
    );
}

fn strip() -> WriteOptions {
    WriteOptions {
        strip_source: true,
        strip_debug: true,
        ..Default::default()
    }
}

fn code(dir: &Path, list: &Path) {
    let chunks: Vec<String> = std::fs::read_to_string(list)
        .expect("list")
        .lines()
        .map(str::trim)
        .filter(|l| l.ends_with(".js"))
        .map(String::from)
        .collect();
    let mut blobs = Vec::with_capacity(chunks.len());
    let mut src_total = 0usize;
    for batch in chunks.chunks(32) {
        let rt = Runtime::new().unwrap();
        let ctx = Context::full(&rt).unwrap();
        ctx.with(|ctx| {
            for name in batch {
                let src = std::fs::read_to_string(dir.join(name)).expect(name);
                src_total += src.len();
                match Module::declare(ctx.clone(), name.as_str(), src) {
                    Ok(m) => blobs.push(m.write(strip()).expect("write")),
                    Err(e) => eprintln!("compile {name}: {e}"),
                }
            }
        });
    }
    let bc: usize = blobs.iter().map(Vec::len).sum();
    let rt = Runtime::new().unwrap();
    let ctx = Context::full(&rt).unwrap();
    let a = usage(&rt);
    ctx.with(|ctx| {
        for b in &blobs {
            // SAFETY: the blobs were written above by this build of QuickJS.
            unsafe { Module::load(ctx.clone(), b) }.expect("load");
        }
    });
    let b = usage(&rt);
    println!(
        "chunks {} source {} B stripped bytecode {} B in RAM {} B",
        chunks.len(),
        src_total,
        bc,
        b.malloc_size - a.malloc_size
    );
    delta(&a, &b);
}

/// One module with `n` never-called functions with empty bodies, of the shapes minified
/// code uses (method, arrow, function expression), against the same module without them.
fn empty(n: usize) {
    let mut with = String::from("export const o={");
    for i in 0..n {
        match i % 3 {
            0 => with.push_str(&format!("m{i}(a,b){{}},")),
            1 => with.push_str(&format!("a{i}:(a,b)=>{{}},")),
            _ => with.push_str(&format!("f{i}:function(a,b){{}},")),
        }
    }
    with.push_str("};");
    let mut without = String::from("export const o={");
    for i in 0..n {
        without.push_str(&format!("m{i}:0,"));
    }
    without.push_str("};");
    let load = |src: String| {
        let rt = Runtime::new().unwrap();
        let ctx = Context::full(&rt).unwrap();
        let blob = ctx.with(|ctx| {
            Module::declare(ctx, "m", src)
                .unwrap()
                .write(strip())
                .unwrap()
        });
        let rt = Runtime::new().unwrap();
        let ctx = Context::full(&rt).unwrap();
        let a = usage(&rt);
        // SAFETY: written above by this build.
        ctx.with(|ctx| {
            unsafe { Module::load(ctx, &blob) }.expect("load");
        });
        let b = usage(&rt);
        (b.malloc_size - a.malloc_size, blob.len())
    };
    let (w, wb) = load(with);
    let (o, ob) = load(without);
    println!(
        "{n} empty functions: {} B in RAM more ({} B each), {} B bytecode more ({} B each)",
        w - o,
        (w - o) / n as i64,
        wb - ob,
        (wb - ob) / n
    );
}

/// Compiles every listed chunk from source into one runtime (source and debug info kept, as
/// the harness and a device without a bytecode cache do) and prints the heap it holds.
fn source(dir: &Path, list: &Path) {
    let rt = Runtime::new().unwrap();
    let ctx = Context::full(&rt).unwrap();
    let a = usage(&rt);
    let mut n = 0;
    ctx.with(|ctx| {
        for name in std::fs::read_to_string(list)
            .expect("list")
            .lines()
            .map(str::trim)
        {
            if !name.ends_with(".js") {
                continue;
            }
            let src = std::fs::read_to_string(dir.join(name)).expect(name);
            match Module::declare(ctx.clone(), name, src) {
                Ok(_) => n += 1,
                Err(e) => eprintln!("compile {name}: {e}"),
            }
        }
    });
    let b = usage(&rt);
    println!(
        "chunks {n} compiled from source, in RAM {} B",
        b.malloc_size - a.malloc_size
    );
    delta(&a, &b);
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    match a.first().map(String::as_str) {
        Some("code") if a.len() == 3 => code(Path::new(&a[1]), Path::new(&a[2])),
        Some("source") if a.len() == 3 => source(Path::new(&a[1]), Path::new(&a[2])),
        Some("empty") if a.len() == 2 => empty(a[1].parse().expect("n")),
        _ => eprintln!("usage: ha_real code|source <dir> <list> | ha_real empty <n>"),
    }
}
