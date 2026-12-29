//! `Date`'s local time follows `Config::time_zone`, the zone `Intl` defaults to, whatever the
//! machine's zone (docs/js/intl.md, "Time zone").

use embedded_browser::Config;

use super::super::HostOptions;
use super::Page;

fn page_in(zone: &str) -> Page {
    let config = Config {
        time_zone: zone.into(),
        ..Config::default()
    };
    Page::with_config("<p>x</p><script>0</script>", HostOptions::default(), config)
}

/// Berlin's local time, from a zone that names it (an IANA name with the zone table, else its
/// POSIX rule): standard and summer time, the `toString` offset, and local times converted back
/// as the spec has it (a skipped time with the offset before the change, a repeated one at its
/// first instant).
fn berlin(zone: &str) {
    let mut p = page_in(zone);
    let got = p.run(
        "const jan = new Date(Date.UTC(2027, 0, 15, 12)), jul = new Date(Date.UTC(2027, 6, 15, 12));
         console.log(jan.getHours(), jan.getTimezoneOffset(), jul.getHours(), jul.getTimezoneOffset());
         console.log(jan.toString(), '|', jul.toTimeString());
         console.log(new Date(2027, 6, 15, 14).getTime() === jul.getTime(),
                     new Date(2027, 0, 15, 13).getTime() === jan.getTime());
         const gap = new Date(2027, 2, 28, 2, 30), twice = new Date(2027, 9, 31, 2, 30);
         console.log(gap.getHours(), gap.getTime() === Date.UTC(2027, 2, 28, 1, 30),
                     twice.getTime() === Date.UTC(2027, 9, 31, 0, 30));
         const d = new Date(Date.UTC(2027, 6, 15, 12)); d.setHours(0);
         console.log(d.getTime() === Date.UTC(2027, 6, 14, 22), Date.parse('2027-07-15T14:00') === jul.getTime());",
    );
    assert_eq!(
        got,
        [
            "13 -60 14 -120",
            "Fri Jan 15 2027 13:00:00 GMT+0100 | 14:00:00 GMT+0200",
            "true true",
            "3 true true",
            "true true"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn date_is_utc_by_default_on_any_machine() {
    let mut p = Page::open("<p>x</p><script>0</script>");
    let got = p.run(
        "const d = new Date(Date.UTC(2027, 6, 15, 12));
         console.log(d.getHours(), d.getTimezoneOffset(), new Date(2027, 6, 15, 12).getTime() === d.getTime(),
                     d.toString())",
    );
    assert_eq!(
        got,
        ["12 0 true Thu Jul 15 2027 12:00:00 GMT+0000"],
        "{:?}",
        p.lines()
    );
}

#[cfg(feature = "js-intl")]
#[test]
fn date_and_intl_follow_the_configured_zone() {
    berlin("Europe/Berlin");
    let mut p = page_in("europe/berlin");
    let got = p.run(
        "const jul = new Date(Date.UTC(2027, 6, 15, 12));
         console.log(Intl.DateTimeFormat().resolvedOptions().timeZone, jul.getHours(),
                     jul.toLocaleString('en-US'), new Intl.DateTimeFormat('en-GB', { timeStyle: 'short' }).format(jul))",
    );
    assert_eq!(
        got,
        ["Europe/Berlin 14 7/15/2027, 2:00:00 PM 14:00"],
        "{:?}",
        p.lines()
    );
}

#[cfg(feature = "js-intl")]
#[test]
fn half_hour_zones_and_unknown_names() {
    let mut p = page_in("Asia/Kolkata");
    let got = p.run(
        "const d = new Date(0);
         console.log(d.getHours(), d.getMinutes(), d.getTimezoneOffset(), d.toTimeString(),
                     Intl.DateTimeFormat().resolvedOptions().timeZone)",
    );
    assert_eq!(
        got,
        ["5 30 -330 05:30:00 GMT+0530 Asia/Calcutta"],
        "{:?}",
        p.lines()
    );
    // A UTC offset is a zone for both.
    let mut p = page_in("-03:30");
    let got = p.run(
        "const d = new Date(0);
         console.log(d.getHours(), d.getTimezoneOffset(), Intl.DateTimeFormat().resolvedOptions().timeZone)",
    );
    assert_eq!(got, ["20 210 -03:30"], "{:?}", p.lines());
    // Unknown to the table (a POSIX rule too, which needs no table only without it): UTC for both.
    for zone in ["Europe/Nowhere", "CET-1CEST,M3.5.0,M10.5.0/3"] {
        let mut p = page_in(zone);
        let got = p.run(
            "console.log(new Date(Date.UTC(2027, 6, 15, 12)).getTimezoneOffset(),
                         Intl.DateTimeFormat().resolvedOptions().timeZone)",
        );
        assert_eq!(got, ["0 UTC"], "{zone}: {:?}", p.lines());
    }
}

/// Without the zone table (the S3) the zone is a POSIX TZ rule.
#[cfg(not(feature = "js-intl"))]
#[test]
fn date_follows_a_posix_rule_without_the_zone_table() {
    berlin("CET-1CEST,M3.5.0,M10.5.0/3");
    let mut p = page_in("<+0530>-5:30");
    let got = p.run(
        "const d = new Date(0); console.log(d.getHours(), d.getMinutes(), d.getTimezoneOffset())",
    );
    assert_eq!(got, ["5 30 -330"], "{:?}", p.lines());
    // A name needs the table: UTC.
    let mut p = page_in("Europe/Berlin");
    let got = p.run("console.log(new Date(Date.UTC(2027, 6, 15, 12)).getTimezoneOffset())");
    assert_eq!(got, ["0"], "{:?}", p.lines());
}

/// The zone is resolved once for the page, not on every `Date` call.
#[test]
fn a_page_resolves_its_zone_once_for_many_dates() {
    #[cfg(feature = "js-intl")]
    let zone = "Europe/Berlin";
    #[cfg(not(feature = "js-intl"))]
    let zone = "CET-1CEST,M3.5.0,M10.5.0/3";
    let mut p = page_in(zone);
    let resolved = || crate::zone::RESOLVED.with(std::cell::Cell::get);
    let before = resolved();
    let got = p.run(
        "let s = 0;
         for (let i = 0; i < 10000; i++) s += new Date(2027, i % 12, 1 + i % 28, 12).getHours();
         console.log(s)",
    );
    assert_eq!(got, ["120000"], "{:?}", p.lines());
    let n = resolved() - before;
    assert!(n <= 1, "the zone was resolved {n} times");
}

/// Dates before the zone's last rule change use today's rules (docs/js/intl.md): New York in
/// April 1969 is in daylight time here (tzdata: standard time until April 27), for `Date` and
/// `Intl` alike.
#[cfg(feature = "js-intl")]
#[test]
fn old_dates_use_the_current_rules() {
    let mut p = page_in("America/New_York");
    let got = p.run(
        "const d = new Date(Date.UTC(1969, 3, 10, 12));
         console.log(d.getTimezoneOffset(), d.getHours(), d.toLocaleTimeString('en-US'))",
    );
    assert_eq!(got, ["240 8 8:00:00 AM"], "{:?}", p.lines());
}
