//! Modules and inserted scripts through the real `Browser` with a fixture `Net` (feature
//! `js-modules`; docs/js/j2-design.md, section 18).

use std::cell::RefCell;
use std::rc::Rc;

use embedded_browser::fixture::FixtureNet;
use embedded_browser::{Browser, Config, LogLine, NetError, NoStore};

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
