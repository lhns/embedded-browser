#[path = "../../common.rs"]
mod common;
use nova_vm::ecmascript::{DefaultHostHooks, GcAgent, String as JsString};
use nova_vm::engine::Bindable;

#[global_allocator]
static A: common::Capped = common::Capped;

// Nova has no heap limit, no interrupt hook and a fixed call-depth check (3500 frames).
fn run(srcs: &[String]) -> Vec<String> {
    let mut agent = GcAgent::new(Default::default(), &DefaultHostHooks);
    let realm = agent.create_default_realm();
    srcs.iter()
        .map(|s| {
            agent.run_in_realm(&realm, |agent, mut gc| {
                let src = JsString::from_str(agent, s, gc.nogc());
                let r = match agent.run_script(src.unbind(), gc.reborrow()) {
                    Ok(v) => {
                        let v = v.unbind();
                        format!("ok {}", v.string_repr(agent, gc.reborrow()).to_string_lossy(agent))
                    }
                    Err(e) => {
                        let v = e.value().unbind();
                        format!("err {}", v.string_repr(agent, gc.reborrow()).to_string_lossy(agent))
                    }
                };
                common::clip(r)
            })
        })
        .collect()
}

fn idle() -> Box<dyn std::any::Any> {
    let mut agent = GcAgent::new(Default::default(), &DefaultHostHooks);
    let realm = agent.create_default_realm();
    Box::new((agent, realm))
}

fn main() {
    common::main_with(run, idle);
}
