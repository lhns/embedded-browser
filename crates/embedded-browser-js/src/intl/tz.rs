//! Time zones over `tz.bin` (format: `tools/intl/gen_tz.py`), read in place from flash with no
//! heap allocation: a zone is an index into the name table and its offset comes from the
//! POSIX TZ rule of the table (current rules only, ADR 0021), or, for the few zones whose TZif
//! lists transitions beyond the table's date (Cuba, Gaza, Hebron), the explicit list up to its
//! end and the rule from then on.

use super::date::{civil_from_days, days_from_civil, days_in_month, weekday_of_days};

static TZ: &[u8] = include_bytes!("tz.bin");

fn u16_at(p: usize) -> usize {
    u16::from_le_bytes([TZ[p], TZ[p + 1]]) as usize
}

fn u32_at(p: usize) -> usize {
    u32::from_le_bytes([TZ[p], TZ[p + 1], TZ[p + 2], TZ[p + 3]]) as usize
}

/// Section offsets and counts of the table.
struct Layout {
    names: usize,
    countries: usize,
    rules: usize,
    lists: usize,
    n: usize,
    c: usize,
    nl: usize,
    name_text: usize,
    rule_text: usize,
    list_text: usize,
}

fn layout() -> Layout {
    debug_assert_eq!(&TZ[..4], b"EBTZ");
    debug_assert_eq!(TZ[4], 2);
    let (n, r, c, nl) = (u16_at(5), u16_at(7), u16_at(9), u16_at(11));
    let names = 13;
    let countries = names + 5 * n;
    let rules = countries + 4 * c;
    let lists = rules + 3 * r;
    let texts = lists + 6 * nl;
    Layout {
        names,
        countries,
        rules,
        lists,
        n,
        c,
        nl,
        name_text: u32_at(texts),
        rule_text: u32_at(texts + 4),
        list_text: u32_at(texts + 8),
    }
}

fn text(start: usize, len: usize) -> &'static str {
    core::str::from_utf8(&TZ[start..start + len]).unwrap_or("")
}

/// A named zone: an index into the table (sorted by ASCII-lowercase name).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Zone(pub(crate) u16);

impl Zone {
    /// The identifier in the table's case.
    pub(crate) fn name(self) -> &'static str {
        let l = layout();
        let p = l.names + 5 * self.0 as usize;
        text(l.name_text + u16_at(p), TZ[p + 2] as usize)
    }

    /// True for a link (not a primary identifier of tzdata).
    pub(crate) fn is_link(self) -> bool {
        let l = layout();
        u16_at(l.names + 5 * self.0 as usize + 3) & 0x8000 != 0
    }

    /// The POSIX TZ string.
    pub(crate) fn rule(self) -> &'static str {
        let l = layout();
        let r = u16_at(l.names + 5 * self.0 as usize + 3) & 0x7fff;
        let p = l.rules + 3 * r;
        text(l.rule_text + u16_at(p), TZ[p + 2] as usize)
    }
}

/// The zone for an identifier, ignoring ASCII case.
pub(crate) fn lookup(name: &str) -> Option<Zone> {
    let l = layout();
    let (mut lo, mut hi) = (0, l.n);
    while lo < hi {
        let mid = (lo + hi) / 2;
        let cand = Zone(mid as u16).name();
        let ord = cand
            .bytes()
            .map(|b| b.to_ascii_lowercase())
            .cmp(name.bytes().map(|b| b.to_ascii_lowercase()));
        match ord {
            core::cmp::Ordering::Equal => return Some(Zone(mid as u16)),
            core::cmp::Ordering::Less => lo = mid + 1,
            core::cmp::Ordering::Greater => hi = mid,
        }
    }
    None
}

/// Every identifier of the table, links included, in table order (ASCII-lowercase sorted).
pub(crate) fn names() -> impl Iterator<Item = Zone> {
    (0..layout().n as u16).map(Zone)
}

/// The primary identifiers (no links), in plain string order: `supportedValuesOf("timeZone")`.
pub(crate) fn primary_names_sorted() -> Vec<&'static str> {
    let mut v: Vec<&'static str> = names().filter(|z| !z.is_link()).map(Zone::name).collect();
    v.sort_unstable();
    v
}

/// The zones of a country (ISO 3166 alpha-2, upper case), in table order.
pub(crate) fn country_zones(cc: &str) -> impl Iterator<Item = Zone> {
    let l = layout();
    let cc = cc.as_bytes();
    let key = move |i: usize| [TZ[l.countries + 4 * i], TZ[l.countries + 4 * i + 1]];
    // Entries are sorted by (code, name); the names order is not the table order, so scan.
    (0..l.c)
        .filter(move |&i| cc.len() == 2 && key(i) == [cc[0], cc[1]])
        .map(move |i| Zone(u16_at(l.countries + 4 * i + 2) as u16))
}

/// A time zone as `Intl` takes it: an identifier or a fixed offset (`+05:30`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimeZone {
    Named(Zone),
    /// Minutes east of UTC.
    Offset(i16),
}

impl TimeZone {
    pub(crate) fn utc() -> Self {
        Self::Named(lookup("UTC").unwrap_or(Zone(0)))
    }

    /// The `timeZone` option's value: an identifier (any case) or `+hh:mm`, `+hhmm`, `+hh`;
    /// `None` when invalid. Names that Node's ICU maps to another identifier (links) are
    /// replaced the same way (`data::TZ_CANON`).
    pub(crate) fn parse(s: &str) -> Option<Self> {
        if let Some(sign) = s.bytes().next().filter(|b| *b == b'+' || *b == b'-') {
            let d = &s[1..];
            let (h, m) = match d.as_bytes() {
                [h1, h2] => (digits(&[*h1, *h2])?, 0),
                [h1, h2, b':', m1, m2] => (digits(&[*h1, *h2])?, digits(&[*m1, *m2])?),
                [h1, h2, m1, m2] => (digits(&[*h1, *h2])?, digits(&[*m1, *m2])?),
                _ => return None,
            };
            if h > 23 || m > 59 {
                return None;
            }
            let v = (h * 60 + m) as i16;
            return Some(Self::Offset(if sign == b'-' { -v } else { v }));
        }
        let z = lookup(s)?;
        let canon = super::data::TZ_CANON
            .binary_search_by_key(&z.0, |e| e.0)
            .map_or(z, |i| Zone(super::data::TZ_CANON[i].1));
        Some(Self::Named(canon))
    }

    /// `resolvedOptions().timeZone`.
    pub(crate) fn name(self) -> String {
        match self {
            Self::Named(z) => z.name().to_owned(),
            Self::Offset(m) => {
                let a = m.unsigned_abs();
                format!(
                    "{}{:02}:{:02}",
                    if m < 0 { '-' } else { '+' },
                    a / 60,
                    a % 60
                )
            }
        }
    }
}

fn digits(d: &[u8; 2]) -> Option<u32> {
    (d[0].is_ascii_digit() && d[1].is_ascii_digit())
        .then(|| u32::from(d[0] - b'0') * 10 + u32::from(d[1] - b'0'))
}

/// The offset in force at an instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ZoneOffset {
    /// Seconds east of UTC.
    pub secs: i32,
    /// Daylight time: the offset is the larger of the rule's two.
    pub dst: bool,
    /// The rule's abbreviation without `<>` (`CET`, `+0530`); empty for offset zones.
    pub abbr: &'static str,
}

/// The offset of `tz` at `utc_ms` (milliseconds since the epoch).
pub(crate) fn offset_at(tz: TimeZone, utc_ms: f64) -> ZoneOffset {
    match tz {
        TimeZone::Offset(m) => ZoneOffset {
            secs: i32::from(m) * 60,
            dst: false,
            abbr: "",
        },
        TimeZone::Named(z) => {
            let t = (utc_ms / 1000.0).floor() as i64;
            if let Some(o) = explicit_at(z, t) {
                return o;
            }
            match Rule::parse(z.rule()) {
                Some(r) => r.at(t),
                None => ZoneOffset {
                    secs: 0,
                    dst: false,
                    abbr: "",
                },
            }
        }
    }
}

/// The offset from the zone's explicit transition list (format: `tools/intl/gen_tz.py`), when
/// it has one and `t` (UTC seconds) is before its end.
fn explicit_at(z: Zone, t: i64) -> Option<ZoneOffset> {
    let l = layout();
    let entry = (0..l.nl).find(|&i| u16_at(l.lists + 6 * i) == z.0 as usize)?;
    let list = l.list_text + u32_at(l.lists + 6 * entry + 2);
    let (n, end) = (u16_at(list), u32_at(list + 2));
    if t >= end as i64 {
        return None;
    }
    let rec = list + 6;
    // The last record starting at or before `t`; record 0 starts at 0 and also serves earlier t.
    let start = |i: usize| u32_at(rec + 16 * i) as i64;
    let (mut lo, mut hi) = (0, n + 1);
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if start(mid) <= t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let p = rec + 16 * lo;
    let abbr = &TZ[p + 9..p + 16];
    let len = abbr.iter().position(|b| *b == 0).unwrap_or(7);
    Some(ZoneOffset {
        secs: i32::from_le_bytes([TZ[p + 4], TZ[p + 5], TZ[p + 6], TZ[p + 7]]),
        dst: TZ[p + 8] != 0,
        abbr: text(p + 9, len),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Day {
    /// `Mm.w.d`
    Month(u8, u8, u8),
    /// `Jn`: 1..=365, February 29 never counted.
    Julian(u16),
    /// `n`: 0..=365, February 29 counted.
    Zero(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Change {
    day: Day,
    /// Seconds after local midnight (may be negative or beyond a day).
    time: i32,
}

impl Change {
    /// Local wall-clock seconds since the epoch of this change in `year`.
    fn local(self, year: i64) -> i64 {
        let jan1 = days_from_civil(year, 1, 1);
        let leap = days_in_month(year, 2) == 29;
        let days = match self.day {
            Day::Julian(n) => jan1 + i64::from(n) - 1 + i64::from(leap && n >= 60),
            Day::Zero(n) => jan1 + i64::from(n),
            Day::Month(m, w, d) => {
                let first = days_from_civil(year, i64::from(m), 1);
                let skew = (i64::from(d) - weekday_of_days(first) + 7) % 7;
                let mut day = first + skew + 7 * (i64::from(w) - 1);
                if day >= first + days_in_month(year, i64::from(m)) {
                    day -= 7;
                }
                day
            }
        };
        days * 86400 + i64::from(self.time)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Dst {
    abbr: &'static str,
    /// Seconds east of UTC.
    secs: i32,
    start: Change,
    end: Change,
}

/// A parsed POSIX TZ string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rule {
    abbr: &'static str,
    secs: i32,
    dst: Option<Dst>,
}

struct Cursor(&'static str);

impl Cursor {
    fn peek(&self) -> Option<u8> {
        self.0.as_bytes().first().copied()
    }

    fn eat(&mut self, c: u8) -> bool {
        let hit = self.peek() == Some(c);
        if hit {
            self.0 = &self.0[1..];
        }
        hit
    }

    fn name(&mut self) -> Option<&'static str> {
        let s = self.0;
        if self.eat(b'<') {
            let end = self.0.find('>')?;
            let n = &self.0[..end];
            self.0 = &self.0[end + 1..];
            return (!n.is_empty()).then_some(n);
        }
        let end = s
            .bytes()
            .position(|b| !b.is_ascii_alphabetic())
            .unwrap_or(s.len());
        self.0 = &s[end..];
        (end >= 3).then(|| &s[..end])
    }

    fn number(&mut self) -> Option<i32> {
        let end = self
            .0
            .bytes()
            .position(|b| !b.is_ascii_digit())
            .unwrap_or(self.0.len());
        let n = self.0[..end].parse().ok();
        self.0 = &self.0[end..];
        n
    }

    /// `[+-]hh[:mm[:ss]]` in seconds.
    fn hms(&mut self) -> Option<i32> {
        let neg = if self.eat(b'-') {
            true
        } else {
            self.eat(b'+');
            false
        };
        let mut secs = self.number()? * 3600;
        if self.eat(b':') {
            secs += self.number()? * 60;
            if self.eat(b':') {
                secs += self.number()?;
            }
        }
        Some(if neg { -secs } else { secs })
    }

    fn change(&mut self) -> Option<Change> {
        let day = if self.eat(b'M') {
            let m = self.number()?;
            let w = if self.eat(b'.') {
                self.number()?
            } else {
                return None;
            };
            let d = if self.eat(b'.') {
                self.number()?
            } else {
                return None;
            };
            if !(1..=12).contains(&m) || !(1..=5).contains(&w) || !(0..=6).contains(&d) {
                return None;
            }
            Day::Month(m as u8, w as u8, d as u8)
        } else if self.eat(b'J') {
            let n = self.number()?;
            if !(1..=365).contains(&n) {
                return None;
            }
            Day::Julian(n as u16)
        } else {
            let n = self.number()?;
            if !(0..=365).contains(&n) {
                return None;
            }
            Day::Zero(n as u16)
        };
        let time = if self.eat(b'/') { self.hms()? } else { 7200 };
        (time.abs() <= 167 * 3600).then_some(Change { day, time })
    }
}

impl Rule {
    fn parse(s: &'static str) -> Option<Rule> {
        let mut c = Cursor(s);
        let abbr = c.name()?;
        let secs = -c.hms()?;
        if c.peek().is_none() {
            return Some(Rule {
                abbr,
                secs,
                dst: None,
            });
        }
        let dabbr = c.name()?;
        let dsecs = match c.peek() {
            Some(b',') | None => secs + 3600,
            _ => -c.hms()?,
        };
        if !c.eat(b',') {
            return None;
        }
        let start = c.change()?;
        if !c.eat(b',') {
            return None;
        }
        let end = c.change()?;
        if c.peek().is_some() {
            return None;
        }
        Some(Rule {
            abbr,
            secs,
            dst: Some(Dst {
                abbr: dabbr,
                secs: dsecs,
                start,
                end,
            }),
        })
    }

    fn at(&self, t: i64) -> ZoneOffset {
        let Some(d) = self.dst else {
            return ZoneOffset {
                secs: self.secs,
                dst: false,
                abbr: self.abbr,
            };
        };
        let year = civil_from_days((t + i64::from(self.secs)).div_euclid(86400)).0;
        // Start is wall time in standard time, end wall time in daylight time.
        let start = d.start.local(year) - i64::from(self.secs);
        let end = d.end.local(year) - i64::from(d.secs);
        let in_dst = if start < end {
            start <= t && t < end
        } else {
            !(end <= t && t < start)
        };
        let (secs, abbr) = if in_dst {
            (d.secs, d.abbr)
        } else {
            (self.secs, self.abbr)
        };
        ZoneOffset {
            secs,
            dst: secs > self.secs.min(d.secs),
            abbr,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intl::fixtures::rows;

    const UTC_0: f64 = 0.0;

    #[test]
    fn lookup_ignores_case_and_finds_links() {
        assert_eq!(lookup("europe/BERLIN").unwrap().name(), "Europe/Berlin");
        assert_eq!(lookup("utc").unwrap().name(), "UTC");
        assert!(lookup("Europe/Nowhere").is_none());
        assert!(lookup("").is_none());
        assert!(lookup("Asia/Calcutta").unwrap().is_link());
        assert!(!lookup("Asia/Kolkata").unwrap().is_link());
    }

    #[test]
    fn every_rule_parses_and_every_name_has_one() {
        let mut n = 0;
        for z in names() {
            assert!(Rule::parse(z.rule()).is_some(), "{} {}", z.name(), z.rule());
            n += 1;
        }
        assert_eq!(n, layout().n);
        let l = layout();
        let rules = u16_at(7);
        for r in 0..rules {
            let p = l.rules + 3 * r;
            let s = text(l.rule_text + u16_at(p), TZ[p + 2] as usize);
            assert!(Rule::parse(s).is_some(), "{s}");
        }
        assert_eq!(rules, 94);
    }

    #[test]
    fn rule_syntax_edge_cases() {
        let r = Rule::parse("<+0530>-5:30").unwrap();
        assert_eq!((r.secs, r.abbr, r.dst), (19800, "+0530", None));
        assert_eq!(Rule::parse("<-03>3").unwrap().secs, -10800);
        assert_eq!(
            Rule::parse("CET-1CEST,M3.5.0,M10.5.0/3")
                .unwrap()
                .dst
                .unwrap()
                .secs,
            7200
        );
        let g = Rule::parse("<-02>2<-01>,M3.5.0/-1,M10.5.0/0").unwrap();
        assert_eq!(g.dst.unwrap().start.time, -3600);
        let j = Rule::parse("EST5EDT,J60/24,300/-1:30:15")
            .unwrap()
            .dst
            .unwrap();
        assert_eq!(j.start.day, Day::Julian(60));
        assert_eq!(j.start.time, 86400);
        assert_eq!(j.end.day, Day::Zero(300));
        assert_eq!(j.end.time, -5415);
        let s = Rule::parse("IST-2IDT,M3.4.4/26,M10.5.0")
            .unwrap()
            .dst
            .unwrap();
        assert_eq!(s.start.time, 26 * 3600);
        // Bad: no offset, bad month, trailing junk, unterminated name.
        for bad in [
            "CET",
            "EST5EDT,M13.1.0,M11.1.0",
            "CET-1CEST,M3.5.0,M10.5.0x",
            "<CET-1",
            "",
            "A1",
        ] {
            assert!(Rule::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn dst_boundaries() {
        let ny = TimeZone::parse("America/New_York").unwrap();
        // 2027-03-14T07:00:00Z is the start (02:00 EST).
        let start = 1_805_007_600.0;
        assert_eq!(offset_at(ny, (start - 1.0) * 1000.0).secs, -18000);
        let o = offset_at(ny, start * 1000.0);
        assert_eq!((o.secs, o.dst, o.abbr), (-14400, true, "EDT"));
        let sydney = TimeZone::parse("Australia/Sydney").unwrap();
        assert!(offset_at(sydney, 1_798_000_000_000.0).dst); // Dec 2026
        assert!(!offset_at(sydney, 1_785_000_000_000.0).dst); // Jul 2026
        // Dublin: summer (IST, +1) counts as daylight although tzdata calls it standard.
        let dublin = TimeZone::parse("Europe/Dublin").unwrap();
        let (jul, jan) = (
            offset_at(dublin, 1_784_000_000_000.0),
            offset_at(dublin, 1_799_000_000_000.0),
        );
        assert_eq!(
            (jul.secs, jul.dst, jan.secs, jan.dst),
            (3600, true, 0, false)
        );
        // Fixed and offset zones.
        assert_eq!(
            offset_at(TimeZone::parse("Asia/Kolkata").unwrap(), UTC_0).secs,
            19800
        );
        assert_eq!(offset_at(TimeZone::Offset(-90), UTC_0).secs, -5400);
        // Time clip extremes stay finite.
        let _ = offset_at(ny, 8.64e15);
        let _ = offset_at(ny, -8.64e15);
    }

    #[test]
    fn parse_time_zone_options() {
        assert_eq!(TimeZone::parse("+0530"), Some(TimeZone::Offset(330)));
        assert_eq!(TimeZone::parse("+05:30").unwrap().name(), "+05:30");
        assert_eq!(TimeZone::parse("-08").unwrap().name(), "-08:00");
        assert_eq!(TimeZone::parse("-00:00").unwrap().name(), "+00:00");
        for bad in [
            "+5",
            "+24:00",
            "+05:60",
            "+05:30:15",
            "1",
            "Asia/Kolkata ",
            "+0a:00",
            "",
        ] {
            assert!(TimeZone::parse(bad).is_none(), "{bad}");
        }
        for utc in [
            "Etc/UTC",
            "Etc/GMT",
            "GMT",
            "utc",
            "Zulu",
            "Etc/GMT+0",
            "Greenwich",
        ] {
            assert_eq!(TimeZone::parse(utc).unwrap().name(), "UTC", "{utc}");
        }
        assert_eq!(
            TimeZone::parse("US/Pacific").unwrap().name(),
            "America/Los_Angeles"
        );
        assert_eq!(TimeZone::parse("Etc/GMT+5").unwrap().name(), "Etc/GMT+5");
    }

    #[test]
    fn countries_and_primaries() {
        let de: Vec<_> = country_zones("DE").map(Zone::name).collect();
        assert!(de.contains(&"Europe/Berlin"));
        assert_eq!(country_zones("ZZ").count(), 0);
        let p = primary_names_sorted();
        assert!(p.windows(2).all(|w| w[0] < w[1]));
        assert!(p.contains(&"Europe/Berlin") && !p.contains(&"Asia/Calcutta"));
    }

    #[test]
    fn matches_the_python_oracle() {
        let mut checked = 0;
        for r in rows(include_str!("fixtures/tz.tsv")) {
            let zone = TimeZone::Named(lookup(&r[0]).unwrap());
            let at = |t: i64| offset_at(zone, t as f64 * 1000.0).secs;
            let jan = 1_798_761_600 + 14 * 86400 + 43200_i64; // 2027-01-15T12:00Z
            let jul = 1_798_761_600 + 195 * 86400 + 43200_i64; // 2027-07-15T12:00Z
            assert_eq!(at(jan), r[1].parse::<i32>().unwrap(), "{} jan", r[0]);
            assert_eq!(at(jul), r[2].parse::<i32>().unwrap(), "{} jul", r[0]);
            for tr in &r[3..] {
                let v: Vec<i64> = tr.split(':').map(|x| x.parse().unwrap()).collect();
                assert_eq!(at(v[0] - 1), v[1] as i32, "{} before {}", r[0], v[0]);
                assert_eq!(at(v[0]), v[2] as i32, "{} after {}", r[0], v[0]);
            }
            checked += 1;
        }
        assert!(checked > 580, "{checked}");
    }

    /// Zones whose TZif lists transitions beyond the table's date (Cuba, Gaza, Hebron): every
    /// stored transition, one second either side.
    #[test]
    fn explicit_transitions_match_the_python_oracle() {
        let mut zones = 0;
        for r in rows(include_str!("fixtures/tz_explicit.tsv")) {
            let zone = TimeZone::Named(lookup(&r[0]).unwrap());
            let at = |t: i64| offset_at(zone, t as f64 * 1000.0).secs;
            for tr in &r[1..] {
                let v: Vec<i64> = tr.split(':').map(|x| x.parse().unwrap()).collect();
                assert_eq!(at(v[0] - 1), v[1] as i32, "{} before {}", r[0], v[0]);
                assert_eq!(at(v[0]), v[2] as i32, "{} after {}", r[0], v[0]);
            }
            zones += 1;
        }
        assert_eq!(zones, 4);
    }

    #[test]
    fn explicit_zones_keep_their_abbreviations_and_daylight_flag() {
        let z = |n| TimeZone::parse(n).unwrap();
        // Havana: DST until 2027-11-07T05:00Z, standard time after, the footer's rule from then.
        let o = offset_at(z("America/Havana"), 1_800_000_000_000.0);
        assert_eq!((o.secs, o.dst, o.abbr), (-14400, true, "CDT"));
        let o = offset_at(z("America/Havana"), 1_830_000_000_000.0);
        assert_eq!((o.secs, o.dst, o.abbr), (-18000, false, "CST"));
        // Gaza in 2086-07 (past the stored window): the footer rule.
        let o = offset_at(z("Asia/Gaza"), 3_680_000_000_000.0);
        assert_eq!((o.secs, o.abbr), (10800, "EEST"));
    }
}
