#[path = "../../common.rs"]
mod common;
use rquickjs::{Context, Runtime, Value};
use std::time::{Duration, Instant};

#[global_allocator]
static A: common::Capped = common::Capped;

fn rt() -> (Runtime, Context) {
    let rt = Runtime::new_with_alloc(rquickjs::allocator::RustAllocator).unwrap();
    rt.set_memory_limit(common::heap_limit());
    rt.set_max_stack_size(common::STACK_LIMIT);
    let ctx = Context::full(&rt).unwrap();
    (rt, ctx)
}

fn run(srcs: &[String]) -> Vec<String> {
    let (rt, ctx) = rt();
    srcs.iter()
        .map(|s| {
            let deadline = Instant::now() + Duration::from_millis(common::TIME_LIMIT_MS);
            rt.set_interrupt_handler(Some(Box::new(move || Instant::now() > deadline)));
            common::clip(ctx.with(|ctx| match ctx.eval::<Value, _>(s.as_str()) {
                Ok(v) => format!(
                    "ok {}",
                    v.as_string().and_then(|s| s.to_string().ok()).unwrap_or_else(|| format!("{v:?}"))
                ),
                Err(_) => {
                    let e = ctx.catch();
                    let msg = e
                        .as_object()
                        .and_then(|o| o.get::<_, String>("message").ok())
                        .unwrap_or_else(|| format!("{e:?}"));
                    format!("err {msg}")
                }
            }))
        })
        .collect()
}

fn idle() -> Box<dyn std::any::Any> {
    Box::new(rt())
}

/// `compile <file>`: JS_Eval with COMPILE_ONLY (parse + bytecode, no run), minimum of 5.
fn compile(src: &str) -> String {
    use rquickjs::qjs;
    let (_rt, ctx) = rt();
    ctx.with(|ctx| {
        let csrc = std::ffi::CString::new(src).unwrap();
        let mut best = std::time::Duration::MAX;
        for _ in 0..5 {
            let t = std::time::Instant::now();
            let flags = (qjs::JS_EVAL_TYPE_GLOBAL | qjs::JS_EVAL_FLAG_COMPILE_ONLY) as i32;
            let v = unsafe { qjs::JS_Eval(ctx.as_raw().as_ptr(), csrc.as_ptr(), src.len() as _, c"x.js".as_ptr(), flags) };
            best = best.min(t.elapsed());
            assert!(!unsafe { qjs::JS_IsException(v) });
            unsafe { qjs::JS_FreeValue(ctx.as_raw().as_ptr(), v) };
        }
        format!("{:.2} ms", best.as_secs_f64() * 1e3)
    })
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.get(1).map(String::as_str) == Some("compile") {
        let src = std::fs::read_to_string(&a[2]).unwrap();
        println!("RESULT compile {} ({} bytes): {}", a[2], src.len(), compile(&src));
        return;
    }
    common::main_with(run, idle);
}
