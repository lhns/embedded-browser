//! Compiled scripts in the browser's store (`code_cache.rs`, docs/js/j2-design.md section 21),
//! through the real `Browser` with a folder store.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use embedded_browser::fixture::FixtureNet;
use embedded_browser::{Browser, Config, FolderStore, LogLine, StoreSecret};

use super::{HostOptions, QuickJsHost};

const URL: &str = "http://dev.local/";

type B = Browser<FixtureNet, FolderStore, QuickJsHost>;

/// 600 functions of about 150 bytes of bytecode each; a timer calls the last one.
fn script() -> String {
    let mut src = String::from("setTimeout(() => console.log('late ' + f599(2)), 100);\n");
    for i in 0..600 {
        src += &format!(
            "function f{i}(a) {{ var t = []; for (var j = 0; j < a; j++) t.push(j * {i} + 'p{i}'); \
             return t.join('-') + [a, {i}].map(x => x + 1).join(); }}\n"
        );
    }
    src += "console.log('ran ' + f1(2));";
    src
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("eb-jsstore-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn open(dir: &Path, secret: Option<StoreSecret>) -> (B, Rc<RefCell<Vec<LogLine>>>) {
    let mut net = FixtureNet::new();
    let html = format!("<script>{}</script>", script());
    net.page(URL, 200, &[("content-type", "text/html")], html.as_bytes());
    let config = Config {
        store_secret: secret,
        ..Config::default()
    };
    let store = FolderStore::new(dir, 64 << 20);
    let mut b = Browser::with_store(config, net, store)
        .with_scripts(QuickJsHost::new(HostOptions::default()));
    let log: Rc<RefCell<Vec<LogLine>>> = Rc::default();
    let l = log.clone();
    b.set_logger(move |line| l.borrow_mut().push(line));
    b.set_clock(0.0);
    (b, log)
}

fn load(b: &mut B, log: &Rc<RefCell<Vec<LogLine>>>) -> Vec<String> {
    log.borrow_mut().clear();
    b.load(URL);
    for t in 0..60 {
        b.set_clock(t as f64 * 10.0);
        b.tick();
    }
    log.borrow().iter().map(|l| l.message.clone()).collect()
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|d| {
            d.filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("jsbc.")
                })
                .collect()
        })
        .unwrap_or_default()
}

const SECRET: StoreSecret = StoreSecret([42; 32]);

#[test]
fn compiled_code_is_kept_in_the_store_and_read_on_the_next_load() {
    let dir = temp("hit");
    let (mut b, log) = open(&dir, Some(SECRET));
    let first = load(&mut b, &log);
    assert!(first.contains(&"ran 0p1-1p13,2".to_string()), "{first:?}");
    assert!(first.iter().any(|l| l.starts_with("late ")), "{first:?}");
    assert_eq!(entries(&dir).len(), 1);
    // The bodies are read from the store: only its MAC table and read window stay in RAM.
    let resident = b.host().lazy_resident().unwrap();
    let blob = std::fs::metadata(&entries(&dir)[0]).unwrap().len() as usize;
    assert!(resident < blob / 2, "resident {resident}, entry {blob}");

    assert_eq!(b.host().store_hits(), 0);

    let second = load(&mut b, &log);
    assert_eq!(first, second);
    assert_eq!(b.host().store_hits(), 1);
    // A page that only read from the store is charged the read window too.
    assert!(
        b.host().lazy_resident().unwrap() >= crate::code_cache::Reads::WINDOW_BYTES,
        "{:?}",
        b.host().lazy_resident()
    );
    assert_eq!(entries(&dir).len(), 1);
    drop(b);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn without_a_secret_nothing_is_kept() {
    let dir = temp("nosecret");
    let (mut b, log) = open(&dir, None);
    let lines = load(&mut b, &log);
    assert!(lines.iter().any(|l| l.starts_with("late ")), "{lines:?}");
    assert!(entries(&dir).is_empty());
    assert!(b.host().lazy_resident().unwrap() > 20_000);
    drop(b);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn bytes_changed_under_a_running_page_stop_its_scripts_and_the_entry_is_compiled_again() {
    let dir = temp("corrupt");
    let (mut b, log) = open(&dir, Some(SECRET));
    load(&mut b, &log);
    // Load from the store, then change the end of the entry (where the last functions'
    // bodies are) before the timer calls the last one, as a swapped card would.
    log.borrow_mut().clear();
    b.load(URL);
    for t in 0..3 {
        b.set_clock(t as f64);
        b.tick();
    }
    let path = entries(&dir).remove(0);
    let mut bytes = std::fs::read(&path).unwrap();
    let n = bytes.len();
    for x in &mut bytes[n - 2048..] {
        *x ^= 0x55;
    }
    // In place: the page holds the file open.
    use std::io::{Seek, SeekFrom, Write};
    let mut f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    f.seek(SeekFrom::Start(0)).unwrap();
    f.write_all(&bytes).unwrap();
    drop(f);
    for t in 0..40 {
        b.set_clock(10.0 + t as f64 * 10.0);
        b.tick();
    }
    let lines: Vec<String> = log.borrow().iter().map(|l| l.message.clone()).collect();
    assert!(lines.iter().any(|l| l.starts_with("ran ")), "{lines:?}");
    assert!(!lines.iter().any(|l| l.starts_with("late ")), "{lines:?}");
    assert!(
        lines.iter().any(|l| l.contains("failed a check")),
        "{lines:?}"
    );
    // The entry is dropped once the page lets go of it; the next load compiles and keeps it.
    let again = load(&mut b, &log);
    assert!(again.iter().any(|l| l.starts_with("late ")), "{again:?}");
    assert_eq!(entries(&dir).len(), 1);
    drop(b);
    let _ = std::fs::remove_dir_all(dir);
}

/// A module graph with a cycle, the root's second import after the cyclic one: read from the
/// store it must resolve as it did compiled, also with one entry missing.
#[cfg(feature = "js-modules")]
#[test]
fn module_graphs_with_a_cycle_load_from_the_store_as_compiled() {
    // Over the size the store keeps.
    let pad = format!("\n/* {} */", "x".repeat(crate::code_cache::MIN_SOURCE));
    let files = [
        (
            "/a.js",
            format!(
                "import {{ b, bump }} from './b.js'; import {{ c }} from './c.js'; export let a = 1; \
                 console.log('>a ' + b + c); bump(); console.log('>a sees ' + b);{pad}"
            ),
        ),
        (
            "/b.js",
            format!(
                "import {{ a }} from './a.js'; export let b = 2; \
                 export function bump() {{ b = 3; console.log('>b sees ' + a); }} console.log('>b');{pad}"
            ),
        ),
        (
            "/c.js",
            format!("export const c = 'c'; console.log('>c');{pad}"),
        ),
    ];
    let dir = temp("modules");
    let mut net = FixtureNet::new();
    net.page(
        URL,
        200,
        &[("content-type", "text/html")],
        br#"<script type="module" src="/a.js"></script>"#,
    );
    for (path, body) in &files {
        let url = url::Url::parse(URL).unwrap().join(path).unwrap();
        net.page(
            url.as_str(),
            200,
            &[("content-type", "text/javascript")],
            body.as_bytes(),
        );
    }
    let config = Config {
        store_secret: Some(SECRET),
        ..Config::default()
    };
    let store = FolderStore::new(&dir, 64 << 20);
    let mut b = Browser::with_store(config, net, store)
        .with_scripts(QuickJsHost::new(HostOptions::default()));
    let log: Rc<RefCell<Vec<LogLine>>> = Rc::default();
    let l = log.clone();
    b.set_logger(move |line| l.borrow_mut().push(line));
    b.set_clock(0.0);
    let said = |b: &mut B| {
        let lines = load(b, &log);
        let said: Vec<String> = lines
            .iter()
            .filter_map(|l| l.strip_prefix('>').map(str::to_owned))
            .collect();
        (said, lines)
    };
    let expected = ["b", "c", "a 2c", "b sees 1", "a sees 3"];
    eprintln!("COLD");
    let (cold, lines) = said(&mut b);
    eprintln!("COLD DONE");
    assert_eq!(cold, expected, "{lines:?}");
    assert_eq!(b.host().store_hits(), 0);
    assert_eq!(entries(&dir).len(), 3);

    eprintln!("WARM");
    let (warm, lines) = said(&mut b);
    eprintln!("WARM DONE");
    assert_eq!(warm, expected, "{lines:?}");
    assert_eq!(b.host().store_hits(), 3);
    assert_eq!(b.host().module_counts().0, 0, "loader misses");

    // One of them gone (evicted): the others still come from the store.
    let mut all = entries(&dir);
    all.sort();
    std::fs::remove_file(&all[1]).unwrap();
    let (mixed, lines) = said(&mut b);
    assert_eq!(mixed, expected, "{lines:?}");
    assert_eq!(b.host().store_hits(), 2);
    assert_eq!(entries(&dir).len(), 3);
    drop(b);
    let _ = std::fs::remove_dir_all(dir);
}

/// The importer's write failing (as out of memory would) leaves its target set: the modules
/// compiled while it resolves (here a short cycle member, compiled inside its root's compile)
/// must not be kept under the importer's key.
#[cfg(feature = "js-modules")]
#[test]
fn an_import_never_writes_under_its_importers_key() {
    let pad = format!("\n/* {} */", "x".repeat(crate::code_cache::MIN_SOURCE));
    let a =
        format!("import {{ s }} from './s.js'; export const a = 'A'; console.log('>a ' + s);{pad}");
    let short = "import { a } from './a.js'; export const s = 'S'; console.log('>s');";
    let dir = temp("poison");
    let mut net = FixtureNet::new();
    net.page(
        URL,
        200,
        &[("content-type", "text/html")],
        br#"<script type="module" src="/a.js"></script>"#,
    );
    for (path, body) in [("a.js", a.as_str()), ("s.js", short)] {
        net.page(
            &format!("{URL}{path}"),
            200,
            &[("content-type", "text/javascript")],
            body.as_bytes(),
        );
    }
    let config = Config {
        store_secret: Some(SECRET),
        ..Config::default()
    };
    let mut b = Browser::with_store(config, net, FolderStore::new(&dir, 64 << 20))
        .with_scripts(QuickJsHost::new(HostOptions::default()));
    let log: Rc<RefCell<Vec<LogLine>>> = Rc::default();
    let l = log.clone();
    b.set_logger(move |line| l.borrow_mut().push(line));
    b.set_clock(0.0);
    crate::lazy::tests::SKIP_HOOK.with(|c| c.set(true));
    let first = load(&mut b, &log);
    let skipped = !crate::lazy::tests::SKIP_HOOK.with(|c| c.replace(false));
    assert!(skipped && first.contains(&">a S".to_string()), "{first:?}");
    // `a` was not written (its hook was skipped), and nothing else under its key.
    assert!(entries(&dir).is_empty(), "{:?}", entries(&dir));
    let second = load(&mut b, &log);
    assert_eq!(first, second);
    drop(b);
    let _ = std::fs::remove_dir_all(dir);
}
