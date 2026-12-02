//! The simulated 24 hours (docs/js/j2-design.md section 9): each corpus item runs a day on the
//! virtual clock while the replayer repeats its periodic messages, taps land now and then, and
//! the network goes away for a while in every period (requests that never answer and then
//! fail, sockets dropped, the page reconnecting). After the first period, which warms up, the
//! host's counts are read at the end of each period, after a full collection: wrappers,
//! detached roots, listeners, timers, open requests and streams, the JS heap and the meter, and
//! the page's node count must be flat or, where the page grows by itself (ESPHome's log), flat
//! once it is at its cap.
//!
//! `EB_SOAK=day` runs 24 periods of an hour; CI does that in a release build (a debug build
//! takes the better part of an hour for the four items, every timer wake being a tick with a
//! style and layout pass). Without it the same code runs five periods of six minutes.

use std::time::Instant;

use super::corpus_tests::{Corpus, DASHBOARD, ESPHOME, HTMX, Item, TASMOTA};
use super::stats::Stats;

const MINUTE: u64 = 60_000;

/// How long a day is.
struct Day {
    /// Periods, each ending in a sample.
    periods: u64,
    /// Minutes in a period.
    minutes: u64,
    full: bool,
}

fn day() -> Day {
    match std::env::var("EB_SOAK").as_deref() {
        Ok("day") => Day {
            periods: 24,
            minutes: 60,
            full: true,
        },
        _ => Day {
            periods: 5,
            minutes: 6,
            full: false,
        },
    }
}

/// What one sample reads.
#[derive(Clone, Debug)]
struct Sample {
    /// `None` once the host stopped the page's scripts.
    stats: Option<Stats>,
    nodes: usize,
}

/// What a corpus item does during a day: a tap now and then, and how often the server pushes
/// its periodic messages.
struct Plan {
    taps: &'static [&'static str],
    pulse_ms: u64,
}

/// Runs a day of `item`, sampling at the end of each period.
fn run(item: &Item, plan: &Plan, day: &Day, allowed: &[&str]) -> Option<Vec<Sample>> {
    let mut c = Corpus::open(item)?;
    c.advance(10_000);
    let mut samples = Vec::new();
    let mut taps = plan.taps.iter().cycle();
    let (outage_at, outage_for) = (day.minutes / 2, (day.minutes / 30).max(1));
    let tap_every = (day.minutes / 6).max(1);
    for period in 1..=day.periods {
        let t0 = Instant::now();
        let mut slowest = 0.0f64;
        for minute in 0..day.minutes {
            let m0 = Instant::now();
            // The network is down for a while in every period: nothing answers, the streams
            // drop, and the page's retries run into it; then the hung requests are reset.
            if minute == outage_at {
                c.b.net_mut().outage = true;
                c.b.net_mut().drop_streams();
            }
            if minute == outage_at + outage_for {
                c.b.net_mut().outage = false;
                c.b.net_mut().fail_hung();
            }
            if minute % tap_every == tap_every / 2 && !plan.taps.is_empty() {
                c.tap(taps.next().unwrap());
            }
            let steps = (MINUTE / plan.pulse_ms).max(1);
            for _ in 0..steps {
                if !c.b.net().outage {
                    c.b.net_mut().pulse();
                }
                c.advance(MINUTE / steps);
            }
            c.b.net_mut().clear();
            slowest = slowest.max(m0.elapsed().as_secs_f64() * 1000.0);
        }
        let stats = c.b.host_mut().stats();
        let nodes = c.b.page_counts().map_or(0, |n| n.nodes);
        eprintln!(
            "{} period {period}: {stats:?} nodes {nodes}, slowest minute {slowest:.0} ms, period {:.1} s",
            item.name,
            t0.elapsed().as_secs_f64()
        );
        samples.push(Sample { stats, nodes });
    }
    // A failed request is the page's to report (htmx logs `htmx:sendError` with `console.error`
    // during an outage); what must not happen is an uncaught error. ESPHome's log is the one
    // page that may fill the page's budget, and then its handlers fail and the host stops it.
    let faults: Vec<String> = c
        .faults()
        .into_iter()
        .filter(|e| !allowed.iter().any(|a| e.contains(a)))
        .collect();
    assert_eq!(faults, Vec::<String>::new(), "faults during the day");
    if allowed.is_empty() {
        assert!(c.b.host().is_running(), "the scripts were stopped");
    }
    Some(samples)
}

/// A count that must not move after the warm-up period, while the page ran.
fn flat(name: &str, samples: &[Sample], read: impl Fn(&Stats) -> usize, slack: usize) {
    let seen: Vec<usize> = samples
        .iter()
        .skip(1)
        .filter_map(|s| s.stats.as_ref())
        .map(read)
        .collect();
    let (lo, hi) = (seen.iter().min().unwrap(), seen.iter().max().unwrap());
    assert!(
        hi - lo <= slack,
        "{name} is not flat: {seen:?} (slack {slack})"
    );
}

/// The nodes of the page, flat after the warm-up period.
fn flat_nodes(samples: &[Sample]) {
    let seen: Vec<usize> = samples.iter().skip(1).map(|s| s.nodes).collect();
    assert!(
        seen.iter().all(|&n| n == seen[0]),
        "nodes are not flat: {seen:?}"
    );
}

/// The counts that are the page's own state, which every item holds.
fn flat_state(samples: &[Sample]) {
    flat("wrappers", samples, |s| s.wrappers, 0);
    flat("listeners", samples, |s| s.listeners, 0);
    flat("timers", samples, |s| s.timers, 0);
    flat("requests", samples, |s| s.requests, 0);
    flat("streams", samples, |s| s.streams, 0);
}

/// The checks every item but ESPHome passes.
fn flat_counts(samples: &[Sample]) {
    flat_state(samples);
    flat("detached roots", samples, |s| s.roots, 0);
    // The heap: what a page's allocations leave after a collection, within a few percent and a
    // few KB (strings come and go).
    let first = samples[1].stats.as_ref().unwrap().heap;
    let slack = first / 20 + 16 * 1024;
    flat("JS heap", samples, |s| s.heap, slack);
    flat("meter", samples, |s| s.meter, slack);
    flat_nodes(samples);
}

#[test]
fn the_dashboard_runs_a_day_flat() {
    let plan = Plan {
        taps: &["#theme", "#card-light\\.ceiling .toggle", "#refresh"],
        pulse_ms: MINUTE,
    };
    let samples = run(&DASHBOARD, &plan, &day(), &[]).unwrap();
    flat_counts(&samples);
}

#[test]
fn htmx_runs_a_day_flat() {
    let plan = Plan {
        taps: &["#door", "#more", "#setpoint button"],
        pulse_ms: MINUTE,
    };
    let samples = run(&HTMX, &plan, &day(), &[]).unwrap();
    flat_counts(&samples);
}

#[test]
fn tasmota_runs_a_day_flat() {
    let plan = Plan {
        taps: &["#o1", "#o2"],
        pulse_ms: MINUTE,
    };
    let Some(samples) = run(&TASMOTA, &plan, &day(), &[]) else {
        return;
    };
    flat_counts(&samples);
}

/// ESPHome's `www.js` appends every log line with `log.innerHTML += ...` and never trims. The
/// nodes rise until the page's budget is full. Then its handlers fail (`RangeError`: a write is
/// refused, and a wrapper cannot be made), an out-of-memory error finds the JS heap above
/// three quarters of the room that is left, and the host stops the page's scripts (section 4):
/// it stays as it is, a static page, and the states it shows stop following the device. The
/// day pins that behaviour and the flat counts before it.
///
/// **KNOWN DEFECT (`js-defect-esphome-log-stop`), not a pass.** Section 9 says the log stops
/// growing and the page keeps working; this is the current, wrong behaviour. When it is fixed
/// this test must assert a running page at the end of the day (and fail until then).
#[test]
fn esphome_known_defect_the_log_stops_the_page_in_hour_six() {
    let day = day();
    let plan = Plan {
        taps: &["#switch-relay button", "#cover-blind button"],
        pulse_ms: MINUTE,
    };
    let allowed = [
        "page heap exhausted",
        "out of memory",
        "scripts stopped (out of memory",
    ];
    let Some(samples) = run(&ESPHOME, &plan, &day, &allowed) else {
        return;
    };
    flat_state(&samples);
    let nodes: Vec<usize> = samples.iter().map(|s| s.nodes).collect();
    assert!(nodes.windows(2).all(|w| w[1] >= w[0]), "{nodes:?}");
    if day.full {
        let stopped = samples.iter().position(|s| s.stats.is_none());
        eprintln!(
            "esphome-v1: the scripts stopped in period {:?}",
            stopped.map(|p| p + 1)
        );
        assert!(
            stopped.is_some_and(|p| samples[p..].iter().all(|s| s.stats.is_none())),
            "KNOWN DEFECT js-defect-esphome-log-stop: expected the page stopped (current behaviour), the design wants it running: {nodes:?}"
        );
        let end = &nodes[nodes.len() - 3..];
        assert!(
            end.iter().all(|&n| n == end[0]),
            "and its log still: {nodes:?}"
        );
    }
}
