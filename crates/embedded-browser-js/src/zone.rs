//! The local time zone, `Config::time_zone` (ADR 0032): `Date`'s local time, through the
//! QuickJS fork's `JS_SetTimezoneOffsetFunc`, comes from the zone `Intl` defaults to. With
//! the zone table (`js-intl`, the P4) the zone is what `Intl` takes, an IANA name or a UTC
//! offset; without it (the S3) a POSIX TZ rule (`CET-1CEST,M3.5.0,M10.5.0/3`). Anything else is
//! UTC, for `Date` and `Intl` alike.
//!
//! Also the POSIX rule reader and the civil-date math the zone table and `Intl` build on.

// ---- civil dates ----

pub(crate) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// (year, month 1..=12, day 1..=31) of a day number since 1970-01-01.
pub(crate) fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

pub(crate) fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// 0 = Sunday.
pub(crate) fn weekday_of_days(days: i64) -> i64 {
    (days + 4).rem_euclid(7)
}

// ---- POSIX TZ rules ----

/// The offset in force at an instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Offset<'a> {
    /// Seconds east of UTC.
    pub secs: i32,
    /// Daylight time: the offset is the larger of the rule's two.
    pub dst: bool,
    /// The rule's abbreviation without `<>` (`CET`, `+0530`); empty for offset zones.
    pub abbr: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Day {
    /// `Mm.w.d`
    Month(u8, u8, u8),
    /// `Jn`: 1..=365, February 29 never counted.
    Julian(u16),
    /// `n`: 0..=365, February 29 counted.
    Zero(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Change {
    pub day: Day,
    /// Seconds after local midnight (may be negative or beyond a day).
    pub time: i32,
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
pub(crate) struct Dst<'a> {
    pub abbr: &'a str,
    /// Seconds east of UTC.
    pub secs: i32,
    pub start: Change,
    pub end: Change,
}

/// A parsed POSIX TZ string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Rule<'a> {
    pub abbr: &'a str,
    pub secs: i32,
    pub dst: Option<Dst<'a>>,
}

struct Cursor<'a>(&'a str);

impl<'a> Cursor<'a> {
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

    fn name(&mut self) -> Option<&'a str> {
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
        // Checked: a configured rule is not the table's.
        let mut secs = self.number()?.checked_mul(3600)?;
        if self.eat(b':') {
            secs = secs.checked_add(self.number()?.checked_mul(60)?)?;
            if self.eat(b':') {
                secs = secs.checked_add(self.number()?)?;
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

impl<'a> Rule<'a> {
    pub(crate) fn parse(s: &'a str) -> Option<Rule<'a>> {
        let mut c = Cursor(s);
        let abbr = c.name()?;
        let secs = -c.hms()?;
        // Offsets past a day are not zones (POSIX allows 24:59:59).
        if secs.abs() > 25 * 3600 {
            return None;
        }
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
        if dsecs.abs() > 25 * 3600 || !c.eat(b',') {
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

    /// The offset at `t`, UTC seconds since the epoch.
    pub(crate) fn at(&self, t: i64) -> Offset<'a> {
        let Some(d) = self.dst else {
            return Offset {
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
        Offset {
            secs,
            dst: secs > self.secs.min(d.secs),
            abbr,
        }
    }
}

// ---- the configured zone ----

/// The offset of `zone` (`Config::time_zone`) at an instant, UTC seconds since the epoch.
fn offset_of(zone: &str) -> impl Fn(i64) -> i32 + '_ {
    #[cfg(feature = "js-intl")]
    {
        use crate::intl::tz::{TimeZone, offset_at};
        let tz = TimeZone::parse(zone).unwrap_or_else(TimeZone::utc);
        move |t: i64| offset_at(tz, t as f64 * 1000.0).secs
    }
    #[cfg(not(feature = "js-intl"))]
    {
        let rule = Rule::parse(zone);
        move |t: i64| rule.map_or(0, |r| r.at(t).secs)
    }
}

/// The offset that turns the local time `local` (seconds) into UTC, as the spec's UTC(t) has
/// it: a time that occurs twice is its first instant, a skipped one takes the offset from
/// before the change. Zones change at most once within a day of `local`.
fn local_offset(at: impl Fn(i64) -> i32, local: i64) -> i32 {
    let (before, after) = (at(local - 86400), at(local + 86400));
    let fits = |o: i32| at(local - i64::from(o)) == o;
    match (fits(before), fits(after)) {
        // The larger offset is the earlier instant.
        (true, true) => before.max(after),
        (false, true) => after,
        _ => before,
    }
}

/// `Date.prototype.getTimezoneOffset`'s value (UTC minus local time, in minutes) in `zone` at
/// `ms`: a UTC time, or with `local` a local time being converted to UTC.
pub(crate) fn minutes_behind(zone: &str, ms: i64, local: bool) -> i32 {
    let at = offset_of(zone);
    let t = ms.div_euclid(1000);
    let secs = if local { local_offset(at, t) } else { at(t) };
    -secs / 60
}

#[cfg(test)]
mod tests {
    use super::*;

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
        // Bad: no offset, bad month, trailing junk, unterminated name, a page's own nonsense.
        for bad in [
            "CET",
            "EST5EDT,M13.1.0,M11.1.0",
            "CET-1CEST,M3.5.0,M10.5.0x",
            "<CET-1",
            "",
            "A1",
            "UTC",
            "Europe/Berlin",
            "AAA99999999999",
            "AAA26",
        ] {
            assert!(Rule::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn local_times_convert_as_the_spec_says() {
        // CET/CEST: 2027-03-28 02:00 local is skipped, 2027-10-31 02:00-03:00 occurs twice.
        let r = Rule::parse("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
        let at = |t: i64| r.at(t).secs;
        let local =
            |y, m, d, h: i64, min: i64| days_from_civil(y, m, d) * 86400 + h * 3600 + min * 60;
        assert_eq!(local_offset(at, local(2027, 1, 15, 12, 0)), 3600);
        assert_eq!(local_offset(at, local(2027, 7, 15, 12, 0)), 7200);
        // Skipped: the offset from before (02:30 is read as 01:30 UTC, 03:30 CEST).
        assert_eq!(local_offset(at, local(2027, 3, 28, 2, 30)), 3600);
        // Twice: the first instant, in CEST.
        assert_eq!(local_offset(at, local(2027, 10, 31, 2, 30)), 7200);
        assert_eq!(local_offset(at, local(2027, 10, 31, 3, 0)), 3600);
        // Southern hemisphere (the rule's start after its end).
        let s = Rule::parse("<-03>3<-02>,M10.1.0/0,M3.4.0/0").unwrap();
        let at = |t: i64| s.at(t).secs;
        assert_eq!(local_offset(at, local(2027, 1, 15, 12, 0)), -7200);
        assert_eq!(local_offset(at, local(2027, 7, 15, 12, 0)), -10800);
    }

    #[test]
    fn minutes_behind_in_the_configured_zone() {
        assert_eq!(minutes_behind("UTC", 0, false), 0);
        assert_eq!(minutes_behind("", 0, true), 0);
        #[cfg(feature = "js-intl")]
        let (berlin, kolkata) = ("Europe/Berlin", "Asia/Kolkata");
        #[cfg(not(feature = "js-intl"))]
        let (berlin, kolkata) = ("CET-1CEST,M3.5.0,M10.5.0/3", "IST-5:30");
        // 2027-07-15T12:00Z
        let jul = 1_815_652_800_000;
        assert_eq!(minutes_behind(berlin, jul, false), -120);
        assert_eq!(minutes_behind(berlin, 0, false), -60);
        assert_eq!(minutes_behind(kolkata, 0, true), -330);
        assert_eq!(minutes_behind(kolkata, -1, false), -330);
    }
}
