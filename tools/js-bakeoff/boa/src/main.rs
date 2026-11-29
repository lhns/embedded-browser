#[path = "../../common.rs"]
mod common;
use boa_engine::{Context, Source};

#[global_allocator]
static A: common::Capped = common::Capped;

fn ctx() -> Context {
    let mut c = Context::default();
    // Boa's knobs: a per-frame loop iteration count, a recursion depth and a VM stack size.
    // There is no heap limit and no interrupt/time hook.
    let l = c.runtime_limits_mut();
    l.set_loop_iteration_limit(50_000_000);
    l.set_recursion_limit(400);
    c
}

fn run(srcs: &[String]) -> Vec<String> {
    let mut c = ctx();
    srcs.iter()
        .map(|s| {
            common::clip(match c.eval(Source::from_bytes(s.as_bytes())) {
                Ok(v) => format!("ok {}", v.display()),
                Err(e) => format!("err {e}"),
            })
        })
        .collect()
}

fn idle() -> Box<dyn std::any::Any> {
    Box::new(ctx())
}

fn main() {
    common::main_with(run, idle);
}
