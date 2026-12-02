//! The J2 corpus through the real `Browser` (docs/js/j2-design.md section 9): the custom
//! dashboard, htmx, Tasmota and ESPHome v1 against their `fixtures.json`, on a virtual clock.
//!
//! The M0 harness's phases are repeated through the real API: load, 10 s of timers and
//! network, a tap on every element with a click handler, then a value and a `change` for the
//! select and the slider (Blitz cannot operate them by touch). The oracle is the M0 network log
//! of each item, zero JS errors and the DOM the fixtures imply. Tasmota's and ESPHome's scripts
//! are fetched (`tools/js-spike/fetch_corpus.py`; GPL and licences), so those tests say so and
//! pass when `testpages/fetched` is missing.

use std::cell::RefCell;
use std::rc::Rc;

use embedded_browser::embedded_graphics_core::prelude::Point;
use embedded_browser::{Browser, Config, LogLevel, LogLine, Method, NoStore, TouchEvent};

use super::{HostOptions, QuickJsHost};
use crate::replay::Replayer;

pub(super) type B = Browser<Replayer, NoStore, QuickJsHost>;

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../");

/// A corpus item: its page and the files the page loads (URL relative to the page, path from
/// the repo root). Files under `testpages/fetched` are not committed.
pub(super) struct Item {
    pub name: &'static str,
    pub dir: &'static str,
    pub files: &'static [(&'static str, &'static str, &'static str)],
}

pub(super) const DASHBOARD: Item = Item {
    name: "dashboard",
    dir: "testpages/js/dashboard",
    files: &[
        (
            "dashboard.js",
            "testpages/js/dashboard/dashboard.js",
            "text/javascript",
        ),
        (
            "dashboard.css",
            "testpages/js/dashboard/dashboard.css",
            "text/css",
        ),
    ],
};
pub(super) const HTMX: Item = Item {
    name: "htmx",
    dir: "testpages/js/htmx",
    files: &[(
        "htmx.min.js",
        "testpages/js/htmx/htmx.min.js",
        "text/javascript",
    )],
};
pub(super) const TASMOTA: Item = Item {
    name: "tasmota",
    dir: "testpages/js/tasmota",
    files: &[(
        "fetched/tasmota/root.js",
        "testpages/fetched/tasmota/root.js",
        "text/javascript",
    )],
};
pub(super) const ESPHOME: Item = Item {
    name: "esphome-v1",
    dir: "testpages/js/esphome-v1",
    files: &[(
        "fetched/esphome-v1/www.js",
        "testpages/fetched/esphome-v1/www.js",
        "text/javascript",
    )],
};

fn read(path: &str) -> Option<String> {
    std::fs::read_to_string(format!("{ROOT}{path}")).ok()
}

/// Generous budgets: the tests run in parallel on a busy machine, and these are wall-clock.
pub(super) fn options() -> HostOptions {
    HostOptions {
        script_ms: 60_000,
        callback_ms: 60_000,
        load_ms: 600_000,
        interrupts: 1_000,
        ..HostOptions::default()
    }
}

/// A corpus page on a virtual clock.
pub(super) struct Corpus {
    pub b: B,
    pub log: Rc<RefCell<Vec<LogLine>>>,
    pub clock: f64,
    pub origin: String,
    /// What the page itself loads (the page and its files), which `network` leaves out.
    loaded: Vec<String>,
    /// Where taps found their elements: `(selector, (x, y))`.
    spots: Vec<(String, (i32, i32))>,
}

impl Corpus {
    /// Opens `item`; `None`, with a message, when its fetched script is missing.
    pub fn open(item: &Item) -> Option<Self> {
        Self::open_with(item, Config::default(), options())
    }

    pub fn open_with(item: &Item, config: Config, options: HostOptions) -> Option<Self> {
        let page = read(&format!("{}/index.html", item.dir))?;
        let mut net = Replayer::new(&read(&format!("{}/fixtures.json", item.dir))?);
        let url = net.url.clone();
        let mut loaded = vec![url.clone()];
        net.serve(&url, "text/html", page.as_bytes());
        for (rel, path, ct) in item.files {
            let Some(body) = read(path) else {
                eprintln!(
                    "skipped {}: {path} is not fetched (python tools/js-spike/fetch_corpus.py)",
                    item.name
                );
                return None;
            };
            let at = url::Url::parse(&url).unwrap().join(rel).unwrap();
            net.serve(at.as_str(), ct, body.as_bytes());
            loaded.push(at.to_string());
        }
        let mut b = Browser::new(config, net).with_scripts(QuickJsHost::new(options));
        let log = Rc::new(RefCell::new(Vec::new()));
        let l = log.clone();
        b.set_logger(move |line| l.borrow_mut().push(line));
        b.set_clock(0.0);
        b.load(&url);
        let origin = url.trim_end_matches('/').to_owned();
        let mut c = Self {
            b,
            log,
            clock: 0.0,
            origin,
            loaded,
            spots: Vec::new(),
        };
        c.pump();
        Some(c)
    }

    /// Ticks until nothing is queued: requests answered, events delivered, tasks run.
    pub fn pump(&mut self) {
        for _ in 0..200 {
            self.b.tick();
            if self.b.is_idle() && !self.b.net().pending() && self.b.next_wake() != Some(0) {
                return;
            }
        }
        panic!("the page did not settle: {:?}", self.errors());
    }

    /// Advances the virtual clock by `ms`, waking at each timer on the way.
    pub fn advance(&mut self, ms: u64) {
        let end = self.clock + ms as f64;
        loop {
            self.pump();
            match self.b.next_wake().map(|w| self.clock + w as f64) {
                Some(t) if t <= end => {
                    self.clock = t.max(self.clock);
                    self.b.set_clock(self.clock);
                }
                _ => break,
            }
        }
        self.clock = end;
        self.b.set_clock(end);
        self.pump();
    }

    /// The center of the first element that matches, from the last layout: where it was last
    /// seen when the page cannot say (its scripts were stopped, or it has no room to make a
    /// wrapper).
    pub fn center(&mut self, selector: &str) -> (i32, i32) {
        let before = self.lines().len();
        self.run(&format!(
            "(() => {{ const r = document.querySelector({selector:?}).getBoundingClientRect();
             console.log('RECT ' + Math.round(r.x + r.width / 2) + ' ' + Math.round(r.y + r.height / 2)) }})()"
        ));
        let line = self.lines()[before..]
            .iter()
            .find(|l| l.starts_with("RECT "))
            .cloned();
        let seen = match line {
            Some(line) => {
                let mut it = line.split(' ').skip(1).map(|n| n.parse::<i32>().unwrap());
                let spot = (it.next().unwrap(), it.next().unwrap());
                self.spots.retain(|(s, _)| s != selector);
                self.spots.push((selector.to_owned(), spot));
                Some(spot)
            }
            None => self
                .spots
                .iter()
                .find(|(s, _)| s == selector)
                .map(|(_, p)| *p),
        };
        seen.unwrap_or_else(|| panic!("no rect for {selector}: {:?}", self.errors()))
    }

    /// A real tap on the first element that matches.
    pub fn tap(&mut self, selector: &str) {
        let (x, y) = self.center(selector);
        let p = Point::new(x, y);
        self.b.touch(TouchEvent::Down(p));
        self.b.touch(TouchEvent::Up(p));
        self.pump();
    }

    /// Runs `source` in the page at the next tick.
    pub fn run(&mut self, source: &str) {
        self.b.host_mut().queue_eval(source);
        self.pump();
    }

    /// Evaluates an expression in the page: its value as the console prints it.
    pub fn eval(&mut self, expr: &str) -> String {
        let before = self.lines().len();
        self.run(&format!("console.log('EVAL ' + ({expr}))"));
        self.lines()[before..]
            .iter()
            .find_map(|l| l.strip_prefix("EVAL ").map(str::to_owned))
            .unwrap_or_else(|| panic!("no value for {expr}: {:?}", self.errors()))
    }

    pub fn lines(&self) -> Vec<String> {
        self.log
            .borrow()
            .iter()
            .map(|l| l.message.clone())
            .collect()
    }

    /// What went wrong: uncaught errors, errors the console printed, a stopped page.
    pub fn errors(&self) -> Vec<String> {
        self.log
            .borrow()
            .iter()
            .filter(|l| l.level == LogLevel::Error || l.message.starts_with("js: scripts stopped"))
            .map(|l| l.message.clone())
            .collect()
    }

    /// The host's own reports: an uncaught error or a stopped page, not what the page prints
    /// with `console.error` (htmx does when a request fails).
    pub fn faults(&self) -> Vec<String> {
        self.errors()
            .into_iter()
            .filter(|e| e.starts_with("js: "))
            .collect()
    }

    /// The requests the scripts made so far, as `METHOD path`, in order, with `body=` for the
    /// first 60 bytes of a body (the M0 log's form). A WebSocket is `WS open`.
    pub fn network(&self) -> Vec<String> {
        self.b
            .net()
            .requests
            .iter()
            .filter(|r| !self.loaded.contains(&r.url))
            .map(|r| {
                let path = r.url.strip_prefix(&self.origin).unwrap_or(&r.url);
                let body = String::from_utf8_lossy(&r.body);
                let kind = match r.method {
                    Method::Get if r.url.starts_with("ws:") => "WS open",
                    m => m.as_str(),
                };
                match body.is_empty() {
                    true => format!("{kind} {path}"),
                    false => format!(
                        "{kind} {path} body={}",
                        body.chars().take(60).collect::<String>()
                    ),
                }
            })
            .collect()
    }

    pub fn text(&mut self, selector: &str) -> String {
        self.eval(&format!(
            "(document.querySelector({selector:?}) || {{ textContent: 'NO ELEMENT' }}).textContent"
        ))
    }
}

/// How many times `what` is in `list`.
fn count(list: &[String], what: &str) -> usize {
    list.iter().filter(|l| l.as_str() == what).count()
}

/// The requests in the order each first appeared: the shape of M0's network log, whose polls
/// repeat as often as the timeline lets them.
fn first_seen(list: &[String]) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for l in list {
        if !seen.contains(l) {
            seen.push(l.clone());
        }
    }
    seen
}

fn no_errors(c: &Corpus) {
    assert_eq!(c.errors(), Vec::<String>::new(), "{:#?}", c.lines());
}

#[test]
fn the_dashboard_loads_listens_and_toggles() {
    let Some(mut c) = Corpus::open(&DASHBOARD) else {
        panic!("the committed dashboard is missing")
    };
    c.advance(10_000);
    // The initial states over REST, then the socket's auth, subscribe and a pushed event.
    let net = c.network();
    assert_eq!(count(&net, "GET /api/states"), 1, "{net:?}");
    assert_eq!(
        count(&net, "WS open ws://panel.local:8123/api/websocket"),
        1,
        "{net:?}"
    );
    assert_eq!(c.b.net().open_streams(), 1);
    let sent: Vec<String> =
        c.b.net()
            .sent
            .iter()
            .map(|(_, m)| match m {
                embedded_browser::Message::Text(t) => t.clone(),
                _ => String::new(),
            })
            .collect();
    assert_eq!(
        sent,
        [
            r#"{"type":"auth","access_token":"synthetic-token"}"#,
            r#"{"id":1,"type":"subscribe_events","event_type":"state_changed"}"#
        ]
    );
    assert_eq!(c.text("#conn"), "online");
    assert_eq!(
        c.eval("document.querySelectorAll('#cards .card').map(c => c.dataset.entity + '=' + c.querySelector('.state').textContent).join()"),
        "sensor.temperature=20.0 °C,light.ceiling=off,switch.fan=on,sensor.humidity=unavailable %,sensor.power=412 W"
    );
    assert_eq!(c.eval("document.querySelectorAll('.card.on').length"), "1");
    assert_eq!(
        c.eval("document.querySelector('#clock').textContent.length"),
        "5"
    );

    // Taps: a card's toggle, the theme button (localStorage), the inline-handler button.
    c.tap("#card-light\\.ceiling .toggle");
    c.tap("#card-switch\\.fan .toggle");
    c.tap("#theme");
    c.tap("#refresh");
    c.advance(3_000);
    let net = c.network();
    // M0's log: the states, the two toggles (the socket is another kind of request).
    let rest: Vec<String> = net
        .iter()
        .filter(|n| !n.starts_with("WS open"))
        .cloned()
        .collect();
    assert_eq!(
        first_seen(&rest),
        [
            "GET /api/states",
            r#"POST /api/services/light/toggle body={"entity_id":"light.ceiling"}"#,
            r#"POST /api/services/switch/toggle body={"entity_id":"switch.fan"}"#
        ],
        "{net:?}"
    );
    assert_eq!(
        count(
            &net,
            r#"POST /api/services/light/toggle body={"entity_id":"light.ceiling"}"#
        ),
        1,
        "{net:?}"
    );
    assert_eq!(count(&net, "GET /api/states"), 2, "refresh() ran: {net:?}");
    assert_eq!(c.eval("localStorage.getItem('theme')"), "dark");
    assert_eq!(c.eval("document.body.className"), "dark");
    no_errors(&c);
}

#[test]
fn the_dashboard_reads_its_theme_from_local_storage_after_a_reload() {
    use crate::host::tests::MapStore;
    let store = MapStore::default();
    let body = read("testpages/js/dashboard/index.html").unwrap();
    let open = |store: MapStore| {
        let mut net = Replayer::new(&read("testpages/js/dashboard/fixtures.json").unwrap());
        net.serve("http://panel.local:8123/", "text/html", body.as_bytes());
        net.serve(
            "http://panel.local:8123/dashboard.js",
            "text/javascript",
            read("testpages/js/dashboard/dashboard.js")
                .unwrap()
                .as_bytes(),
        );
        let mut b = Browser::with_store(Config::default(), net, store)
            .with_scripts(QuickJsHost::new(options()));
        b.set_clock(0.0);
        b.load("http://panel.local:8123/");
        for _ in 0..100 {
            b.tick();
        }
        b
    };
    let mut b = open(store);
    b.host_mut()
        .queue_eval("localStorage.setItem('theme', 'dark')");
    b.tick();
    // A new browser on the same store: the dashboard's `localStorage.getItem('theme')` at load
    // adds the class.
    let mut again = open(b.store().clone());
    let lines = Rc::new(RefCell::new(Vec::<String>::new()));
    let l = lines.clone();
    again.set_logger(move |line| l.borrow_mut().push(line.message));
    again
        .host_mut()
        .queue_eval("console.log('body ' + document.body.className)");
    again.tick();
    assert_eq!(*lines.borrow(), ["body dark"]);
}

#[test]
fn htmx_polls_swaps_and_posts() {
    let Some(mut c) = Corpus::open(&HTMX) else {
        panic!("the committed htmx page is missing")
    };
    c.advance(10_000);
    let net = c.network();
    // `load, every 2s` on a 10 s run: the first at load, then every 2 s.
    let polls = count(&net, "GET /status");
    assert!((5..=7).contains(&polls), "{polls} polls: {net:?}");
    assert_eq!(c.text("#status"), "Door closed, 18.2 °C");
    // M0's interactions: the toggle, the details, the form.
    c.tap("#door");
    c.advance(3_000);
    assert_eq!(c.text("#result"), "Swapped by htmx: door opening");
    assert_eq!(c.text("#alerts"), "Door moving");
    c.tap("#more");
    c.advance(3_000);
    assert_eq!(c.text("#details"), "Battery 87%Last opened 07:42");
    assert_eq!(c.eval("document.getElementById('details').tagName"), "UL");
    c.tap("#setpoint button");
    c.advance(3_000);
    assert_eq!(c.text("#result"), "Setpoint saved");
    let net = c.network();
    assert_eq!(count(&net, "POST /door/toggle"), 1, "{net:?}");
    assert_eq!(count(&net, "GET /details"), 1, "{net:?}");
    assert_eq!(count(&net, "POST /setpoint body=temp=21"), 1, "{net:?}");
    no_errors(&c);
}

#[test]
fn tasmota_polls_and_its_inline_handlers_run() {
    let Some(mut c) = Corpus::open(&TASMOTA) else {
        return;
    };
    c.advance(10_000);
    // la() on load, then lt = setTimeout(la, 2345) after each answer.
    let net = c.network();
    let polls = count(&net, "GET /?m=1");
    assert!((4..=6).contains(&polls), "{polls} polls: {net:?}");
    assert!(
        c.text("#l1").contains("ESP32 Temperature41.2°C"),
        "{}",
        c.text("#l1")
    );
    assert_eq!(c.eval("document.querySelectorAll('#l1 tr').length"), "4");
    // jd() named the unnamed controls after their ids.
    assert_eq!(c.eval("document.getElementById('o1').name"), "o1");
    // The buttons' inline onclick='la("&o=1")', and the slider's onchange='lc("d",0,value)',
    // where `value` is the input's own.
    c.run("(() => { const s = document.getElementById('sl4'); s.value = '42'; s.dispatchEvent(new Event('change')) })()");
    c.tap("#o1");
    c.tap("#o2");
    c.advance(3_000);
    // M0's log, with the load event as a browser stringifies it in the first request (M0's stub
    // gave `[object Object]`).
    assert_eq!(
        first_seen(&c.network()),
        [
            "GET /?m=1[object%20Event]",
            "GET /?m=1",
            "GET /?m=1&d0=42",
            "GET /?m=1&o=1",
            "GET /?m=1&o=2"
        ],
        "{:?}",
        c.network()
    );
    no_errors(&c);
}

#[test]
fn esphome_streams_logs_and_states_and_posts_its_actions() {
    let Some(mut c) = Corpus::open(&ESPHOME) else {
        return;
    };
    c.advance(10_000);
    let net = c.network();
    assert_eq!(count(&net, "GET /events"), 1, "{net:?}");
    // State events, both id forms.
    let cell = |c: &mut Corpus, row: &str| {
        c.eval(&format!(
            "document.querySelector({row:?}).children[1].textContent"
        ))
    };
    assert_eq!(cell(&mut c, "#sensor-temperature"), "21.5 °C");
    assert_eq!(cell(&mut c, "tr[data-name=Humidity]"), "45 %");
    assert_eq!(cell(&mut c, "#switch-relay"), "ON");
    assert_eq!(cell(&mut c, "tr[data-name=\"Desk lamp\"]"), "OFF");
    assert_eq!(cell(&mut c, "#select-mode"), "Auto");
    // The log: coloured lines become spans, a multi-line entry repeats its header.
    assert_eq!(
        c.eval("document.querySelectorAll('#log span').length"),
        "3",
        "{}",
        c.eval("document.getElementById('log').innerHTML")
    );
    assert_eq!(
        c.eval("document.querySelector('#log span.d').textContent.includes('Sending state')"),
        "true"
    );
    assert!(
        c.eval("document.getElementById('log').textContent")
            .contains("plain line")
    );
    // M0's interactions: every button, then the select.
    c.tap("#switch-relay button");
    c.tap("tr[data-name=\"Desk lamp\"] button");
    c.tap("#cover-blind button");
    c.tap("#cover-blind button + button");
    c.run("(() => { const s = document.querySelector('#select-mode select'); s.value = 'Manual'; s.dispatchEvent(new Event('change')) })()");
    c.advance(3_000);
    let net = c.network();
    for want in [
        "POST /switch/relay/toggle",
        "POST /light/Desk%20lamp/toggle",
        "POST /cover/blind/open",
        "POST /cover/blind/close",
        "POST /select/mode/set?option=Manual",
    ] {
        assert_eq!(count(&net, want), 1, "{want}: {net:?}");
    }
    no_errors(&c);
}
