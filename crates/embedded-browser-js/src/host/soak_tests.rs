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
    stats: Stats,
    nodes: usize,
    /// The slowest minute's wall time, ms.
    ms: f64,
}

/// What a corpus item does during a day: a tap now and then, and how often the server pushes
/// its periodic messages.
struct Plan {
    taps: &'static [&'static str],
    pulse_ms: u64,
}

/// Runs a day of `item`, sampling at the end of each period.
fn run(item: &Item, plan: &Plan, day: &Day) -> Option<Vec<Sample>> {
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
        let stats = c.b.host_mut().stats().expect("the page still runs");
        let nodes = c.b.page_counts().map_or(0, |n| n.nodes);
        eprintln!(
            "{} period {period}: {stats:?} nodes {nodes}, slowest minute {slowest:.0} ms, period {:.1} s",
            item.name,
            t0.elapsed().as_secs_f64()
        );
        samples.push(Sample {
            stats,
            nodes,
            ms: slowest,
        });
    }
    // A failed request is the page's to report (htmx logs `htmx:sendError` with `console.error`
    // during an outage); what must not happen is an uncaught error, but a refused write.
    let faults: Vec<String> = c
        .faults()
        .into_iter()
        .filter(|e| !e.contains("page heap exhausted"))
        .collect();
    assert_eq!(faults, Vec::<String>::new(), "faults during the day");
    assert!(c.b.host().is_running(), "the scripts were stopped");
    Some(samples)
}

/// A count that must not move after the warm-up period.
fn flat(name: &str, samples: &[Sample], read: impl Fn(&Sample) -> usize, slack: usize) {
    let seen: Vec<usize> = samples.iter().skip(1).map(&read).collect();
    let (lo, hi) = (seen.iter().min().unwrap(), seen.iter().max().unwrap());
    assert!(
        hi - lo <= slack,
        "{name} is not flat: {seen:?} (slack {slack})"
    );
}

/// The checks every item passes.
fn flat_counts(samples: &[Sample]) {
    flat("wrappers", samples, |s| s.stats.wrappers, 0);
    flat("detached roots", samples, |s| s.stats.roots, 0);
    flat("listeners", samples, |s| s.stats.listeners, 0);
    flat("timers", samples, |s| s.stats.timers, 0);
    flat("requests", samples, |s| s.stats.requests, 0);
    flat("streams", samples, |s| s.stats.streams, 0);
    // The heap: what a page's allocations leave after a collection, within a few percent and a
    // few KB (strings come and go).
    let slack = samples[1].stats.heap / 20 + 16 * 1024;
    flat("JS heap", samples, |s| s.stats.heap, slack);
    flat("meter", samples, |s| s.stats.meter, slack);
}

#[test]
fn the_dashboard_runs_a_day_flat() {
    let plan = Plan {
        taps: &["#theme", "#card-light\\.ceiling .toggle", "#refresh"],
        pulse_ms: MINUTE,
    };
    let samples = run(&DASHBOARD, &plan, &day()).unwrap();
    flat_counts(&samples);
    flat("nodes", &samples, |s| s.nodes, 0);
}

#[test]
fn htmx_runs_a_day_flat() {
    let plan = Plan {
        taps: &["#door", "#more", "#setpoint button"],
        pulse_ms: MINUTE,
    };
    let samples = run(&HTMX, &plan, &day()).unwrap();
    flat_counts(&samples);
    flat("nodes", &samples, |s| s.nodes, 0);
}

#[test]
fn tasmota_runs_a_day_flat() {
    let plan = Plan {
        taps: &["#o1", "#o2"],
        pulse_ms: MINUTE,
    };
    let Some(samples) = run(&TASMOTA, &plan, &day()) else {
        return;
    };
    flat_counts(&samples);
    flat("nodes", &samples, |s| s.nodes, 0);
}

/// ESPHome's `www.js` appends every log line with `log.innerHTML += ...` and never trims.
/// The nodes rise until the page's budget refuses a write (a `RangeError` in its handler, so
/// the newest lines fall off the end), and then the page stays there: the counts that are not
/// the log are flat all day, and a minute at the cap costs what it cost when the cap was
/// reached.
#[test]
fn esphome_runs_a_day_and_its_log_ends_at_the_cut() {
    let day = day();
    let plan = Plan {
        taps: &["#switch-relay button", "#cover-blind button"],
        pulse_ms: MINUTE,
    };
    let Some(samples) = run(&ESPHOME, &plan, &day) else {
        return;
    };
    flat("wrappers", &samples, |s| s.stats.wrappers, 0);
    flat("listeners", &samples, |s| s.stats.listeners, 0);
    flat("timers", &samples, |s| s.stats.timers, 0);
    flat("requests", &samples, |s| s.stats.requests, 0);
    flat("streams", &samples, |s| s.stats.streams, 0);
    let nodes: Vec<usize> = samples.iter().map(|s| s.nodes).collect();
    assert!(nodes.windows(2).all(|w| w[1] >= w[0]), "{nodes:?}");
    if day.full {
        let at_cap = &samples[samples.len() - 4..];
        assert!(
            at_cap.iter().all(|s| s.nodes == at_cap[0].nodes),
            "the log is at its cap by the last hours: {nodes:?}"
        );
        let slowest = at_cap.iter().map(|s| s.ms).fold(0.0, f64::max);
        let fastest = at_cap.iter().map(|s| s.ms).fold(f64::MAX, f64::min);
        assert!(
            slowest < 3.0 * fastest,
            "a minute's cost at the cap is bounded: {slowest:.0} against {fastest:.0} ms"
        );
    }
}
