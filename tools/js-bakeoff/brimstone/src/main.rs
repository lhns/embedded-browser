#[path = "../../common.rs"]
mod common;
use std::rc::Rc;
use brimstone_core::{
    common::{error::FormatOptions, options::OptionsBuilder},
    parser::source::Source,
    runtime::{Context, ContextBuilder},
};

#[global_allocator]
static A: common::Capped = common::Capped;

fn ctx() -> Context {
    brimstone_serialized_heap::init();
    let options = OptionsBuilder::new()
        .min_heap_size(1 << 20)
        .max_heap_size(common::heap_limit())
        .build()
        .unwrap();
    ContextBuilder::new().set_options(Rc::new(options)).build().unwrap()
}

// evaluate_script returns no completion value, so a second script throws `r` to show it.
fn run(srcs: &[String]) -> Vec<String> {
    let mut cx = ctx();
    let mut out = vec![];
    for s in srcs {
        let s = format!("var r = undefined; {s}\n;throw 'value ' + String(r)");
        let src = Rc::new(Source::new_for_string("probe.js", brimstone_core::common::wtf_8::Wtf8String::from_string(s)).unwrap());
        out.push(common::clip(match cx.evaluate_script(src) {
            Ok(()) => "ok".into(),
            Err(e) => format!("err {}", e.format(cx, &FormatOptions::new(false))),
        }));
    }
    out
}

fn idle() -> Box<dyn std::any::Any> {
    Box::new(ctx())
}

fn main() {
    common::main_with(run, idle);
}
