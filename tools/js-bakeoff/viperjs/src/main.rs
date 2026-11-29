#[path = "../../common.rs"]
mod common;
use viperjs::api::Engine;

#[global_allocator]
static A: common::Capped = common::Capped;

fn engine() -> Engine {
    let mut e = Engine::new();
    e.set_heap_budget(common::heap_limit());
    e.set_time_budget(Some(std::time::Duration::from_millis(common::TIME_LIMIT_MS)));
    e
}

fn run(srcs: &[String]) -> Vec<String> {
    let mut e = engine();
    srcs.iter()
        .map(|s| {
            common::clip(match e.eval(s) {
                Ok(v) => format!("ok {}", e.text(v).unwrap_or_default()),
                Err(err) => format!("err {err:?}"),
            })
        })
        .collect()
}

fn idle() -> Box<dyn std::any::Any> {
    Box::new(engine())
}

/// `compile <file>`: parse + compile only (no run), minimum of 5, and a full eval of the source.
fn compile(src: &str) -> String {
    let mut e = engine();
    let mut best = std::time::Duration::MAX;
    for _ in 0..5 {
        let t = std::time::Instant::now();
        let script = viperjs::parser::parse_script(src).expect("parses");
        let chunk = viperjs::compile::compile_script(&script, e.heap_mut()).expect("compiles");
        best = best.min(t.elapsed());
        drop(chunk);
    }
    format!("{:.2} ms", best.as_secs_f64() * 1e3)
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
