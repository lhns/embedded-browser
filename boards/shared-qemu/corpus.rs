//! The JS corpus (testpages/js) on the device in QEMU (boards/s3-qemu-browser with `js-corpus`
//! and boards/p4-qemu-browser include this file): the real script host, live connections.
//! Each item's page and its HTTP, WebSocket and EventSource traffic come through `EspNet` from
//! scripts/qemu-corpus-server.py on the host (QEMU's 10.0.2.2), which replays the item's
//! `fixtures.json`. The checks are a subset of crates/embedded-browser-js/src/host/corpus_tests.rs.
//!
//! One line per item: `eb: corpus <item>: ok|FAIL|skipped, load ..., tap-to-pixel ..., errors N`,
//! then `eb: corpus: done, ...`. "busy" is the time inside `tick`, `touch` and the render
//! calls only; under the P4's `-icount shift=0` that is the instruction count (1 us = 1000).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use embedded_browser::embedded_graphics_core::prelude::Point;
use embedded_browser::{BlobStore, Browser, LoadStatus, LogLevel, LogLine, Net, TouchEvent};
use embedded_browser_js::QuickJsHost;

/// The host as seen from QEMU's user-mode network (slirp).
const HOST: &str = "http://10.0.2.2";
/// An item's page load, and one wait for a value: a wait ends sooner at the item's own limit.
const LOAD_LIMIT: Duration = Duration::from_secs(300);
const WAIT_LIMIT: Duration = Duration::from_secs(120);
const ITEM_LIMIT: Duration = Duration::from_secs(420);
/// One evaluation in the page, and the pause between a wait's tries.
const EVAL_LIMIT: Duration = Duration::from_secs(60);
const TRY_PAUSE: Duration = Duration::from_millis(250);

enum Want {
    Is(&'static str),
    Has(&'static str),
}

enum Step {
    /// Wait until the JS expression's value, as text, matches.
    Wait(&'static str, Want),
    /// A real tap on the first element that matches the selector.
    Tap(&'static str),
}

struct Item {
    name: &'static str,
    steps: &'static [Step],
}

use Step::{Tap, Wait};
use Want::{Has, Is};

/// Each item's port and fetched script, shared with scripts/qemu-corpus-server.py and
/// scripts/qemu-corpus-check.sh.
const MANIFEST: &str = include_str!("../../testpages/js/qemu-corpus.txt");

/// The manifest's rows as whitespace-separated fields; `#` starts a comment.
fn rows() -> impl Iterator<Item = Vec<&'static str>> {
    MANIFEST
        .lines()
        .map(|line| {
            line.split('#')
                .next()
                .unwrap_or_default()
                .split_whitespace()
                .collect::<Vec<_>>()
        })
        .filter(|fields| !fields.is_empty())
}

/// An item's port (of scripts/qemu-corpus-server.py) and whether its script is fetched, not
/// committed (tools/js-spike/fetch_corpus.py): then it is skipped when the server answers it
/// 404. Anything else that keeps an item from loading fails it.
fn entry(name: &str) -> (u16, bool) {
    let fields = rows()
        .find(|fields| fields[0] == name)
        .unwrap_or_else(|| panic!("corpus item {name} is not in testpages/js/qemu-corpus.txt"));
    let port = fields
        .get(1)
        .and_then(|p| p.parse().ok())
        .unwrap_or_else(|| panic!("corpus item {name}: no port in testpages/js/qemu-corpus.txt"));
    (port, fields.get(2).is_some_and(|script| *script != "-"))
}

const ITEMS: &[Item] = &[
    Item {
        name: "dashboard",
        steps: &[
            // The REST states, then the socket's auth and a pushed event (five cards).
            Wait("document.getElementById('conn').textContent", Is("online")),
            Wait("document.querySelectorAll('#cards .card').length", Is("5")),
            Tap("#theme"),
            Wait("document.body.className", Is("dark")),
            Tap("#card-light\\.ceiling .toggle"),
        ],
    },
    Item {
        name: "htmx",
        steps: &[
            Wait(
                "document.getElementById('status').textContent",
                Has("Door closed"),
            ),
            Tap("#door"),
            Wait(
                "document.getElementById('result').textContent",
                Is("Swapped by htmx: door opening"),
            ),
        ],
    },
    Item {
        name: "petite-vue",
        steps: &[
            Wait(
                "document.querySelector('p').textContent.trim()",
                Is("Count: 0"),
            ),
            Tap("button"),
            Wait(
                "document.querySelector('p').textContent.trim()",
                Is("Count: 1"),
            ),
        ],
    },
    Item {
        name: "esphome-v1",
        steps: &[
            Wait(
                "document.querySelector('#sensor-temperature').children[1].textContent",
                Has("21.5"),
            ),
            Wait(
                "document.querySelector('#select-mode').children[1].textContent",
                Is("Auto"),
            ),
            Wait("document.querySelectorAll('#log span').length", Is("3")),
            Tap("#switch-relay button"),
        ],
    },
    Item {
        name: "tasmota",
        steps: &[
            Wait("document.querySelectorAll('#l1 tr').length", Is("4")),
            Wait(
                "document.getElementById('l1').textContent",
                Has("ESP32 Temperature41.2"),
            ),
            Wait("document.getElementById('o1').name", Is("o1")),
            Tap("#o1"),
        ],
    },
];

/// Renders what the board shows and says whether anything was drawn.
type Render<'a, N, S> = &'a mut dyn FnMut(&mut Browser<N, S, QuickJsHost>) -> bool;

/// What the page printed that matters: its errors and the answers to `eval`.
type Log = Rc<RefCell<Vec<(LogLevel, String)>>>;

struct Run<'a, N: Net, S: BlobStore> {
    browser: &'a mut Browser<N, S, QuickJsHost>,
    render: Render<'a, N, S>,
    log: Log,
    seq: u32,
    /// Time inside `tick`, `touch` and `render` since the phase began.
    busy: Duration,
    /// When the item must be done.
    deadline: Instant,
}

/// Runs every item against the server and prints the results; restores the board's log.
pub fn run<N: Net, S: BlobStore>(
    browser: &mut Browser<N, S, QuickJsHost>,
    render: Render<'_, N, S>,
) {
    let log: Log = Rc::default();
    let l = log.clone();
    browser.set_logger(move |line: LogLine| {
        if line.level == LogLevel::Error
            || line.message.starts_with("EVAL")
            || line.message.starts_with("js: scripts stopped")
        {
            l.borrow_mut().push((line.level, line.message));
        }
    });
    let (mut passed, mut failed, mut skipped) = (0, 0, 0);
    let mut run = Run {
        browser,
        render,
        log,
        seq: 0,
        busy: Duration::ZERO,
        deadline: Instant::now(),
    };
    for fields in rows() {
        assert!(
            ITEMS.iter().any(|item| item.name == fields[0]),
            "corpus item {} has no steps",
            fields[0]
        );
    }
    for item in ITEMS {
        match run.item(item) {
            Outcome::Ok => passed += 1,
            Outcome::Failed => failed += 1,
            Outcome::Skipped => skipped += 1,
        }
    }
    println!("eb: corpus: done, {passed} passed, {failed} failed, {skipped} skipped");
    run.browser
        .set_logger(|line: LogLine| println!("eb: log {:?}: {}", line.level, line.message));
}

enum Outcome {
    Ok,
    Failed,
    Skipped,
}

/// A JS string literal for `s`.
fn js_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

impl<N: Net, S: BlobStore> Run<'_, N, S> {
    fn item(&mut self, item: &Item) -> Outcome {
        self.log.borrow_mut().clear();
        let (port, fetched) = entry(item.name);
        let url = format!("{HOST}:{port}/");
        self.busy = Duration::ZERO;

        // Load: until idle, then the first render.
        let start = Instant::now();
        self.browser.load(&url);
        let until = start + LOAD_LIMIT;
        while !(self.browser.is_idle() && *self.browser.load_status() != LoadStatus::Loading)
            && Instant::now() < until
        {
            self.tick();
        }
        self.draw();
        let load = (start.elapsed(), self.busy);
        self.deadline = Instant::now() + ITEM_LIMIT;
        let status = self.browser.load_status().clone();

        // `None`: no tap yet; `Some(None)`: a tap that drew nothing; else its (wall, busy).
        let mut tap: Option<Option<(Duration, Duration)>> = None;
        let mut result = match status {
            LoadStatus::Loaded => Ok(()),
            other => Err(format!("page not loaded: {other:?}")),
        };
        let not_loaded = result.is_err();
        let mut script_missing = false;
        if !not_loaded {
            for step in item.steps {
                let r = match step {
                    Wait(expr, want) => self.wait(expr, want),
                    Tap(selector) => self.tap(selector, &mut tap),
                };
                if let Err(e) = r {
                    result = Err(e);
                    break;
                }
            }
            // The third-party script was not fetched: the server's 404.
            script_missing = fetched
                && self
                    .log
                    .borrow()
                    .iter()
                    .any(|(_, m)| m.contains("/fetched/") && m.contains("failed: HTTP 404"));
        }
        let errors: Vec<String> = self
            .log
            .borrow()
            .iter()
            .filter(|(level, m)| *level == LogLevel::Error || m.starts_with("js: scripts stopped"))
            .map(|(_, m)| m.clone())
            .collect();
        let (verdict, reason, outcome) = match result {
            _ if script_missing => (
                "skipped",
                Some("script not fetched".to_owned()),
                Outcome::Skipped,
            ),
            Err(e) => ("FAIL", Some(e), Outcome::Failed),
            Ok(()) if !errors.is_empty() => (
                "FAIL",
                Some(format!("script errors: {}", errors[0])),
                Outcome::Failed,
            ),
            Ok(()) => ("ok", None, Outcome::Ok),
        };
        let tap_text = match tap {
            Some(Some((wall, busy))) => format!(
                "tap-to-pixel {} ms (busy {} us)",
                wall.as_millis(),
                busy.as_micros()
            ),
            _ => "tap-to-pixel none".to_owned(),
        };
        println!(
            "eb: corpus {}: {verdict}, load {} ms (busy {} us), {tap_text}, errors {}{}",
            item.name,
            load.0.as_millis(),
            load.1.as_micros(),
            errors.len(),
            reason.map(|r| format!(", {r}")).unwrap_or_default()
        );
        for e in errors.iter().take(5) {
            println!("eb: corpus {}: error: {e}", item.name);
        }
        outcome
    }

    /// One `tick`, then a short sleep if it had nothing to draw.
    fn tick(&mut self) {
        let t = Instant::now();
        let drew = self.browser.tick();
        self.busy += t.elapsed();
        if !drew {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Ticks for `span`: the page's network and timers run.
    fn pump(&mut self, span: Duration) {
        let until = Instant::now() + span;
        while Instant::now() < until {
            self.tick();
        }
    }

    /// Renders what the board shows, timed; whether anything was drawn.
    fn draw(&mut self) -> bool {
        let t = Instant::now();
        let drawn = (self.render)(self.browser);
        self.busy += t.elapsed();
        drawn
    }

    /// Runs `expr` in the page and returns its value as text; `None` if it did not answer.
    fn eval(&mut self, expr: &str) -> Option<String> {
        self.seq += 1;
        let tag = format!("EVAL{} ", self.seq);
        let source = format!(
            "try {{ console.log({} + String({expr})) }} catch (e) {{ console.log({} + 'throws ' + e) }}",
            js_str(&tag),
            js_str(&tag)
        );
        self.browser.host_mut().queue_eval(&source);
        let until = Instant::now() + EVAL_LIMIT;
        while Instant::now() < until {
            self.tick();
            let found = self
                .log
                .borrow()
                .iter()
                .find_map(|(_, m)| m.strip_prefix(&tag).map(str::to_owned));
            if found.is_some() {
                return found;
            }
        }
        None
    }

    /// Time left for a step: its own limit or the item's.
    fn limit(&self) -> Instant {
        (Instant::now() + WAIT_LIMIT).min(self.deadline)
    }

    fn wait(&mut self, expr: &str, want: &Want) -> Result<(), String> {
        let until = self.limit();
        let mut last = None;
        loop {
            last = self.eval(expr).or(last);
            let ok = last.as_deref().is_some_and(|v| match want {
                Want::Is(w) => v == *w,
                Want::Has(w) => v.contains(w),
            });
            if ok {
                return Ok(());
            }
            if Instant::now() >= until {
                let (kind, w) = match want {
                    Want::Is(w) => ("is", w),
                    Want::Has(w) => ("has", w),
                };
                return Err(format!(
                    "wait {expr}: want {kind} {w:?}, got {:?}",
                    last.unwrap_or_default()
                ));
            }
            self.pump(TRY_PAUSE);
        }
    }

    /// A tap on the first match. The item's first tap is also timed from its touch down to the
    /// first render with damage (`first`, once).
    fn tap(
        &mut self,
        selector: &str,
        first: &mut Option<Option<(Duration, Duration)>>,
    ) -> Result<(), String> {
        let find = format!(
            "(() => {{ const e = document.querySelector({}); if (!e) return 'none'; \
             const r = e.getBoundingClientRect(); \
             return Math.round(r.x + r.width / 2) + ' ' + Math.round(r.y + r.height / 2) }})()",
            js_str(selector)
        );
        let until = self.limit();
        let spot = loop {
            let v = self.eval(&find).unwrap_or_default();
            let mut it = v.split(' ').map(|n| n.parse::<i32>());
            if let (Some(Ok(x)), Some(Ok(y))) = (it.next(), it.next()) {
                break Point::new(x, y);
            }
            if Instant::now() >= until {
                return Err(format!("tap {selector}: no element ({v})"));
            }
            self.pump(TRY_PAUSE);
        };
        if first.is_some() {
            self.browser.touch(TouchEvent::Down(spot));
            self.browser.touch(TouchEvent::Up(spot));
            self.pump(TRY_PAUSE);
            return Ok(());
        }
        // Draw what is pending first: the tap's damage is then its own.
        self.draw();
        let wall = Instant::now();
        self.busy = Duration::ZERO;
        let t = Instant::now();
        self.browser.touch(TouchEvent::Down(spot));
        self.browser.touch(TouchEvent::Up(spot));
        self.busy += t.elapsed();
        let until = wall + Duration::from_secs(30);
        loop {
            self.tick();
            if self.draw() {
                *first = Some(Some((wall.elapsed(), self.busy)));
                return Ok(());
            }
            if Instant::now() >= until {
                // A tap that changes nothing visible has no figure.
                *first = Some(None);
                return Ok(());
            }
        }
    }
}
