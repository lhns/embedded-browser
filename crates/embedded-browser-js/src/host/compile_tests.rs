//! Compile time does not count against a script's budget (docs/js/j2-design.md, section 19).

use std::cell::RefCell;
use std::rc::Rc;

use embedded_browser::fixture::FixtureNet;
use embedded_browser::{Browser, Config, LogLine};

use super::{HostOptions, QuickJsHost};

#[test]
fn compile_time_does_not_count_against_the_script_budget() {
    // A large script with little to run: compiling it takes longer than the budget.
    let mut src = String::from("function unused() {\n");
    for i in 0..4_000 {
        src += &format!(
            "  function f{i}(a, b) {{ return [a, b, {i}].map(x => x * 2 + a - b).join(); }}\n"
        );
    }
    src += "}\nconsole.log('>ran');";
    let options = HostOptions {
        script_ms: 20,
        ..HostOptions::default()
    };
    let mut net = FixtureNet::new();
    let html = format!("<script>{src}</script>");
    net.page(
        "http://dev.local/",
        200,
        &[("content-type", "text/html")],
        html.as_bytes(),
    );
    // Room for its bytecode.
    let mut config = Config::default();
    config.limits.js_heap = 6 << 20;
    let mut b = Browser::new(config, net).with_scripts(QuickJsHost::new(options));
    let log: Rc<RefCell<Vec<LogLine>>> = Rc::default();
    let l = log.clone();
    b.set_logger(move |line| l.borrow_mut().push(line));
    b.set_clock(0.0);
    b.load("http://dev.local/");
    for _ in 0..50 {
        b.tick();
    }
    let compile = b.host().compile_time().unwrap();
    assert!(
        compile.as_millis() > 20,
        "compiled in {compile:?}: make the script larger"
    );
    let lines: Vec<String> = log.borrow().iter().map(|l| l.message.clone()).collect();
    assert!(lines.contains(&">ran".to_string()), "{lines:?}");
    assert!(
        !lines.iter().any(|l| l.contains("interrupted")),
        "{lines:?}"
    );
}
