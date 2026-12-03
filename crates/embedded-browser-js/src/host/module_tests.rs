//! Modules and inserted scripts through the real `Browser` with a fixture `Net` (feature
//! `js-modules`; docs/js/j2-design.md, section 19).

use std::cell::RefCell;
use std::rc::Rc;

use embedded_browser::fixture::FixtureNet;
use embedded_browser::{Browser, Config, LogLine, NetError, NoStore, ScriptHost};

use super::{HostOptions, QuickJsHost};

type B = Browser<FixtureNet, NoStore, QuickJsHost>;

const URL: &str = "http://dev.local/";
const JS: &[(&str, &str)] = &[("content-type", "text/javascript")];

struct Page {
    b: B,
    log: Rc<RefCell<Vec<LogLine>>>,
}

impl Page {
    /// The page at `URL`, with `files` as JavaScript at their URLs (relative to the page).
    fn open(html: &str, files: &[(&str, &str)]) -> Self {
        Self::with(
            html,
            files,
            HostOptions::default(),
            Config::default(),
            |_| {},
        )
    }

    fn with(
        html: &str,
        files: &[(&str, &str)],
        options: HostOptions,
        config: Config,
        more: impl FnOnce(&mut FixtureNet),
    ) -> Self {
        let mut net = FixtureNet::new();
        net.page(URL, 200, &[("content-type", "text/html")], html.as_bytes());
        for (path, body) in files {
            let url = url::Url::parse(URL).unwrap().join(path).unwrap();
            net.page(url.as_str(), 200, JS, body.as_bytes());
        }
        more(&mut net);
        let mut b = Browser::new(config, net).with_scripts(QuickJsHost::new(options));
        let log = Rc::new(RefCell::new(Vec::new()));
        let l = log.clone();
        b.set_logger(move |line| l.borrow_mut().push(line));
        b.set_clock(0.0);
        b.load(URL);
        let mut p = Self { b, log };
        p.settle();
        p
    }

    fn settle(&mut self) {
        for _ in 0..100 {
            self.b.tick();
        }
    }

    fn lines(&self) -> Vec<String> {
        self.log
            .borrow()
            .iter()
            .map(|l| l.message.clone())
            .collect()
    }

    /// The console lines that start with `>` (the tests' own), without it.
    fn said(&self) -> Vec<String> {
        self.lines()
            .iter()
            .filter_map(|l| l.strip_prefix('>').map(str::to_owned))
            .collect()
    }

    fn has(&self, needle: &str) -> bool {
        self.lines().iter().any(|l| l.contains(needle))
    }

    fn run(&mut self, source: &str) {
        self.b.host_mut().queue_eval(source);
        self.settle();
    }

    fn misses(&self) -> usize {
        self.b.host().module_counts().0
    }

    fn nested(&self) -> usize {
        self.b.host().module_counts().1
    }

    fn fetched(&self, url: &str) -> usize {
        self.b
            .net()
            .requests
            .iter()
            .filter(|r| r.url == url)
            .count()
    }
}

#[test]
fn module_scripts_run_in_tree_order_with_classic_ones_and_dom_content_loaded_waits() {
    let p = Page::open(
        r#"<script>console.log('>classic a');
             document.addEventListener('DOMContentLoaded', () => console.log('>dcl'));
             addEventListener('load', () => console.log('>load'));</script>
           <script type="module" src="/m.js"></script>
           <script type="module">import { dep } from './lib/dep.js'; console.log('>inline ' + dep);</script>
           <script nomodule>console.log('>nomodule')</script>
           <script>console.log('>classic b')</script>"#,
        &[
            (
                "/m.js",
                "import { dep } from './lib/dep.js'; console.log('>m ' + dep);",
            ),
            (
                "/lib/dep.js",
                "import { leaf } from './leaf.js'; console.log('>dep'); export const dep = leaf + 1;",
            ),
            (
                "/lib/leaf.js",
                "console.log('>leaf'); export const leaf = 41;",
            ),
        ],
    );
    assert_eq!(
        p.said(),
        [
            "classic a",
            "leaf",
            "dep",
            "m 42",
            "inline 42",
            "classic b",
            "dcl",
            "load"
        ],
        "{:?}",
        p.lines()
    );
    // Each module once, fetched once; each compiled on its own, imports first.
    assert_eq!(p.fetched("http://dev.local/lib/dep.js"), 1);
    assert_eq!(p.misses(), 0);
    assert_eq!(p.nested(), 0);
}

#[test]
fn a_module_only_page_runs() {
    let p = Page::open(
        r#"<p>x</p><script type="module">console.log('>only ' + typeof document)</script>"#,
        &[],
    );
    assert_eq!(p.said(), ["only object"]);
}

#[test]
fn cycles_instantiate_once_with_live_bindings() {
    let p = Page::open(
        r#"<script type="module" src="/a.js"></script>"#,
        &[
            (
                "/a.js",
                "import { b, bump } from './b.js'; export let a = 1; console.log('>a ' + b); bump(); console.log('>a sees ' + b);",
            ),
            (
                "/b.js",
                "import { a } from './a.js'; export let b = 2; export function bump() { b = 3; console.log('>b sees ' + a); } console.log('>b');",
            ),
        ],
    );
    assert_eq!(
        p.said(),
        ["b", "a 2", "b sees 1", "a sees 3"],
        "{:?}",
        p.lines()
    );
    assert_eq!(p.misses(), 0);
    // A cycle compiles with its root.
    assert!(p.nested() > 0);
}

#[test]
fn dynamic_import_waits_for_its_graph_and_resolves_the_namespace() {
    let mut p = Page::open(
        r#"<script>
          const one = import('./lazy/main.js');
          const two = import('./lazy/main.js');
          console.log('>asked');
          Promise.all([one, two]).then(([a, b]) => {
            console.log('>got ' + a.v + ' ' + Object.keys(a).join() + ' ' + (a === b));
            globalThis.first = a;
          }, e => console.log('>failed ' + e));
        </script>"#,
        &[
            (
                "/lazy/main.js",
                "import { w } from './dep.js'; export const v = w * 2; export default 'd';",
            ),
            ("/lazy/dep.js", "export const w = 21;"),
        ],
    );
    assert_eq!(
        p.said(),
        ["asked", "got 42 default,v true"],
        "{:?}",
        p.lines()
    );
    // Once loaded, an import settles without a fetch, to the same namespace.
    p.run("import('./lazy/main.js').then(ns => console.log('>again ' + (ns === first)));");
    assert!(
        p.said().contains(&"again true".to_string()),
        "{:?}",
        p.lines()
    );
    assert_eq!(p.fetched("http://dev.local/lazy/main.js"), 1);
    // From a module, relative to it.
    p.run("import('./lazy/main.js').then(ns => import('./lazy/dep.js')).then(ns => console.log('>dep ' + ns.w));");
    assert!(p.said().contains(&"dep 21".to_string()));
    assert_eq!(p.misses(), 0);
}

#[test]
fn import_meta_url_is_where_the_module_came_from() {
    let p = Page::with(
        r#"<script type="module">console.log('>inline ' + import.meta.url);
             import('./old/m.js').then(ns => console.log('>m ' + ns.url + ' ' + ns.dep));</script>"#,
        &[
            (
                "/new/m.js",
                "import { dep } from './dep.js'; export const url = import.meta.url; export { dep };",
            ),
            ("/new/dep.js", "export const dep = import.meta.url;"),
        ],
        HostOptions::default(),
        Config::default(),
        |net| {
            net.page(
                "http://dev.local/old/m.js",
                302,
                &[("location", "/new/m.js")],
                b"",
            );
        },
    );
    assert_eq!(
        p.said(),
        [
            "inline http://dev.local/",
            "m http://dev.local/new/m.js http://dev.local/new/dep.js"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn failed_imports_reject_or_log_and_the_page_goes_on() {
    let mut p = Page::with(
        r#"<script type="module">import './missing.js'; console.log('>never');</script>
           <script type="module" src="/bad.js"></script>
           <script>console.log('>still here')</script>"#,
        &[
            ("/bad.js", "export const = ;"),
            ("/imports-bad.js", "import './bad.js'; export const x = 1;"),
            ("/bare.js", "import 'lit'; export const x = 1;"),
            (
                "/attrs.js",
                "import data from './data.json' with { type: 'json' }; export { data };",
            ),
        ],
        HostOptions::default(),
        Config::default(),
        |net| {
            net.page(
                "http://dev.local/data.json",
                200,
                &[("content-type", "application/json")],
                b"{}",
            );
            net.page(
                "http://dev.local/page.html",
                200,
                &[("content-type", "text/html")],
                b"<p>",
            );
            net.fail("http://dev.local/down.js", NetError::Failed("reset".into()));
        },
    );
    assert_eq!(p.said(), ["still here"], "{:?}", p.lines());
    assert!(p.has("js: module http://dev.local/missing.js failed: HTTP 404"));
    assert!(p.has("SyntaxError"), "{:?}", p.lines());
    for (url, why) in [
        ("./missing.js", "missing"),
        ("./down.js", "down"),
        ("./bad.js", "bad"),
        ("./imports-bad.js", "imports-bad"),
        ("./bare.js", "bare"),
        ("lit", "bare-dynamic"),
        ("./attrs.js", "attrs"),
        ("./page.html", "html"),
    ] {
        p.run(&format!(
            "import('{url}').then(() => console.log('>{why} loaded'), e => console.log('>{why} ' + e.name));"
        ));
    }
    let said = p.said();
    for why in [
        "missing",
        "down",
        "bad",
        "imports-bad",
        "bare",
        "bare-dynamic",
        "attrs",
        "html",
    ] {
        assert!(
            said.iter()
                .any(|s| s.starts_with(why) && !s.ends_with("loaded")),
            "{why}: {said:?}"
        );
    }
    // A failed fetch is tried again by the next import.
    let before = p.fetched("http://dev.local/missing.js");
    p.run("import('./missing.js').catch(() => console.log('>retried'));");
    assert!(p.said().contains(&"retried".to_string()));
    assert_eq!(p.fetched("http://dev.local/missing.js"), before + 1);
    p.run("console.log('>alive')");
    assert!(p.said().contains(&"alive".to_string()));
    assert_eq!(p.misses(), 0);
}

#[test]
fn modules_from_another_origin_follow_the_src_rule_and_hide_their_errors() {
    let p = Page::with(
        r#"<script type="module">
             import { lib } from 'http://cdn.example/lib.js';
             console.log('>lib ' + lib);
             import('http://cdn.example/broken.js').catch(e => console.log('>broken ' + e.message));
           </script>"#,
        &[],
        HostOptions::default(),
        Config::default(),
        |net| {
            net.page(
                "http://cdn.example/lib.js",
                200,
                JS,
                b"export const lib = 'ok';",
            );
            net.page(
                "http://cdn.example/broken.js",
                200,
                JS,
                b"let secret = 'token' +;",
            );
        },
    );
    let said = p.said();
    assert!(said.contains(&"lib ok".to_string()), "{:?}", p.lines());
    let broken = said
        .iter()
        .find(|s| s.starts_with("broken"))
        .expect("rejected");
    assert!(
        !broken.contains("token") && !broken.contains("secret"),
        "{broken}"
    );
}

#[test]
fn script_elements_js_inserts_run_and_fire_load_or_error() {
    let p = Page::open(
        r#"<script>
          const s = document.createElement('script');
          s.src = '/chunk.js';
          s.addEventListener('load', () => console.log('>chunk load ' + globalThis.chunk));
          document.head.appendChild(s);
          const bad = document.createElement('script');
          bad.src = '/nope.js';
          bad.onerror = () => console.log('>nope error');
          document.body.appendChild(bad);
          const inline = document.createElement('script');
          inline.textContent = "console.log('>inline inserted')";
          document.body.appendChild(inline);
          const later = document.createElement('script');
          document.body.appendChild(later);
          later.src = '/later.js';
          const m = document.createElement('script');
          m.type = 'module';
          m.src = '/mod.js';
          m.onload = () => console.log('>module load');
          document.body.appendChild(m);
          const never = document.createElement('script');
          never.src = '/detached.js';
          document.body.innerHTML += '<script>console.log(">from innerHTML")<\/script>';
          console.log('>inserted');
        </script>"#,
        &[
            ("/chunk.js", "globalThis.chunk = 'ran';"),
            ("/later.js", "console.log('>later');"),
            ("/mod.js", "import './dep.js'; console.log('>module');"),
            ("/dep.js", "console.log('>module dep');"),
            ("/detached.js", "console.log('>detached');"),
        ],
    );
    let said = p.said();
    for want in [
        "inserted",
        "chunk load ran",
        "nope error",
        "inline inserted",
        "later",
        "module dep",
        "module",
        "module load",
    ] {
        assert!(said.contains(&want.to_string()), "{want}: {:#?}", p.lines());
    }
    assert!(
        !said
            .iter()
            .any(|s| s == "from innerHTML" || s == "detached")
    );
    // Each ran once.
    assert_eq!(said.iter().filter(|s| *s == "later").count(), 1);
}

#[test]
fn a_module_over_script_bytes_fails() {
    let mut config = Config::default();
    config.limits.script_bytes = 1024;
    let big = format!("export const x = '{}';", "a".repeat(2000));
    let p = Page::with(
        r#"<script>import('./big.js').then(() => console.log('>loaded'), e => console.log('>failed ' + e.name));</script>"#,
        &[("/big.js", &big)],
        HostOptions::default(),
        config,
        |_| {},
    );
    assert_eq!(p.said(), ["failed TypeError"], "{:?}", p.lines());
}

#[test]
fn navigation_and_a_stop_mid_graph_end_cleanly() {
    let mut p = Page::with(
        r#"<script type="module" src="/slow.js"></script><script>console.log('>after')</script>"#,
        &[("/slow.js", "import './hang.js'; console.log('>slow');")],
        HostOptions::default(),
        Config::default(),
        |net| {
            net.hang("http://dev.local/hang.js");
            net.page(
                "http://dev.local/next",
                200,
                &[("content-type", "text/html")],
                b"<script>console.log('>next')</script>",
            );
        },
    );
    // The page's later scripts wait for the module's graph.
    assert!(p.said().is_empty(), "{:?}", p.lines());
    p.b.load("http://dev.local/next");
    p.settle();
    assert_eq!(p.said(), ["next"]);
    assert!(!p.b.net().cancelled.is_empty());
}

#[test]
fn a_cycle_with_a_broken_member_fails_every_import_of_it_and_nothing_dangles() {
    let mut p = Page::open(
        r#"<script>
          const tell = n => import(n).then(() => console.log('>' + n + ' ok'), e => console.log('>' + n + ' ' + e.name));
          tell('./a.js').then(() => tell('./b.js')).then(() => tell('./a.js'));
        </script>"#,
        &[
            ("/a.js", "import { b } from './b.js'; export const a = 1;"),
            (
                "/b.js",
                "import { a } from './a.js'; export const b = 2; this is not javascript",
            ),
        ],
    );
    let said = p.said();
    assert_eq!(said.len(), 3, "{:?}", p.lines());
    assert!(said.iter().all(|s| !s.ends_with(" ok")), "{said:?}");
    p.run("console.log('>alive')");
    assert!(p.said().contains(&"alive".to_string()));
    assert_eq!(p.misses(), 0);
}

#[test]
fn a_wide_graph_loads_past_the_fetch_limits() {
    // 24 modules, while the page's own requests hold 14 of the core's 16 slots.
    let mut files: Vec<(String, String)> = (0..24)
        .map(|i| (format!("/w/{i}.js"), format!("export const v = {i};")))
        .collect();
    let imports: String = (0..24)
        .map(|i| format!("import {{ v as v{i} }} from './w/{i}.js';"))
        .collect();
    let sum: String = (0..24).map(|i| format!("v{i}+")).collect();
    files.push((
        "/root.js".into(),
        format!("{imports} console.log('>sum ' + ({sum}0));"),
    ));
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let p = Page::with(
        r#"<script>for (let i = 0; i < 14; i++) fetch('/slow?' + i);</script>
           <script type="module" src="/root.js"></script>"#,
        &files,
        HostOptions::default(),
        Config::default(),
        |net| {
            for i in 0..14 {
                net.hang(&format!("http://dev.local/slow?{i}"));
            }
        },
    );
    assert_eq!(p.said(), ["sum 276"], "{:?}", p.lines());
    assert_eq!(p.misses(), 0);
}

#[test]
fn stopping_the_scripts_mid_graph_cancels_its_fetches() {
    let options = HostOptions {
        interrupts: 1,
        callback_ms: 20,
        ..HostOptions::default()
    };
    let mut p = Page::with(
        r#"<script>import('./slow.js'); setTimeout(() => { for (;;) {} }, 10);</script>"#,
        &[("/slow.js", "import './hang.js';")],
        options,
        Config::default(),
        |net| {
            net.hang("http://dev.local/hang.js");
        },
    );
    p.b.set_clock(100.0);
    p.settle();
    assert!(p.has("scripts stopped"), "{:?}", p.lines());
    let hang =
        p.b.net()
            .requests
            .iter()
            .position(|r| r.url == "http://dev.local/hang.js")
            .expect("fetched");
    let _ = hang;
    assert!(!p.b.net().cancelled.is_empty());
    assert!(!p.b.host().is_running());
}

#[test]
fn the_meter_returns_to_zero_after_a_page_with_modules_waiting() {
    let mut p = Page::with(
        r#"<script type="module" src="/root.js"></script>"#,
        &[
            ("/root.js", "import './a.js'; import './hang.js';"),
            ("/a.js", "export const a = 'x'.repeat(10);"),
        ],
        HostOptions::default(),
        Config::default(),
        |net| {
            net.hang("http://dev.local/hang.js");
            net.page(
                "http://dev.local/plain",
                200,
                &[("content-type", "text/html")],
                b"<p>plain</p>",
            );
        },
    );
    let meter = p.b.host().meter().unwrap();
    assert!(meter.used() > 0);
    p.b.load("http://dev.local/plain");
    p.settle();
    assert_eq!(meter.used(), 0);
}

#[test]
fn work_ready_in_memory_asks_for_the_next_tick() {
    let mut net = FixtureNet::new();
    let html = (0..6)
        .map(|i| format!("<script type=module>console.log('>m{i}')</script>"))
        .collect::<String>();
    net.page(URL, 200, &[("content-type", "text/html")], html.as_bytes());
    let mut b =
        Browser::new(Config::default(), net).with_scripts(QuickJsHost::new(HostOptions::default()));
    let log: Rc<RefCell<Vec<LogLine>>> = Rc::default();
    let l = log.clone();
    b.set_logger(move |line| l.borrow_mut().push(line));
    b.set_clock(0.0);
    b.load(URL);
    let ran = |log: &Rc<RefCell<Vec<LogLine>>>| {
        log.borrow()
            .iter()
            .filter(|l| l.message.starts_with(">m"))
            .count()
    };
    for _ in 0..200 {
        b.tick();
        if ran(&log) == 6 {
            break;
        }
        // Once the scripts started, what is left needs no network: the board must tick again
        // at once.
        if b.host().is_running() {
            assert_eq!(b.next_wake(), Some(0), "{} ran", ran(&log));
        }
    }
    assert_eq!(ran(&log), 6);
}

/// With custom elements: a module script JS inserts defines an element the page already has.
/// `define` upgrades the document's elements of that name in tree order (constructor,
/// observed attributes, `connectedCallback`) before the module's next statement, and an element
/// inserted after the script upgrades on insertion.
#[cfg(feature = "js-custom-elements")]
#[test]
fn an_inserted_module_that_defines_a_custom_element_upgrades_the_page_in_order() {
    let p = Page::open(
        r#"<x-greet id=a mood=calm></x-greet><p><x-greet id=b></x-greet></p>
           <script>
             customElements.whenDefined('x-greet').then(() => console.log('>whenDefined'));
             const s = document.createElement('script');
             s.type = 'module';
             s.src = '/greet.js';
             s.onload = () => {
               console.log('>script load');
               const c = document.createElement('x-greet');
               c.id = 'c';
               document.body.appendChild(c);
               console.log('>after insert ' + (c instanceof customElements.get('x-greet')));
             };
             document.head.appendChild(s);
             console.log('>inserted');
           </script>"#,
        &[(
            "/greet.js",
            "import { tag } from './tag.js';
             class Greet extends HTMLElement {
               static get observedAttributes() { return ['mood']; }
               constructor() { super(); console.log('>construct ' + this.id); }
               attributeChangedCallback(n, o, v) { console.log('>attr ' + this.id + ' ' + n + '=' + v); }
               connectedCallback() { console.log('>connected ' + this.id); }
             }
             customElements.define(tag, Greet);
             console.log('>defined ' + (document.getElementById('a') instanceof Greet));",
        ), ("/tag.js", "export const tag = 'x-greet';")],
    );
    assert_eq!(
        p.said(),
        [
            "inserted",
            "construct a",
            "attr a mood=calm",
            "connected a",
            "construct b",
            "connected b",
            "defined true",
            "whenDefined",
            "script load",
            "construct ",
            "connected c",
            "after insert true",
        ],
        "{:?}",
        p.lines()
    );
    assert_eq!(p.misses(), 0);
}
