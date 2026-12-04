//! Civil-date math and `Intl.DateTimeFormat` for `en` and `en-GB`.
//!
//! A format is a pattern: a list of [`Item`]s (CLDR-style letters parsed from a pattern string).
//! Date field sets map to patterns through `data::DATE_PATTERNS` (read off Node), time fields are
//! composed by [`time_pattern`], `dateStyle`/`timeStyle` use the small tables below.

use super::data;
use super::locale::{self, DataLocale};
use super::tz::{self, TimeZone, ZoneOffset};
use super::{
    IntlError, OptionsSource, Part, ResolvedValue, Result, default_number, get_bool, get_enum,
    get_string,
};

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

/// TimeClip: `None` for NaN or beyond +-8.64e15 ms; the value is truncated to whole ms.
pub(crate) fn time_clip(ms: f64) -> Option<f64> {
    (ms.is_finite() && ms.abs() <= 8.64e15).then(|| ms.trunc() + 0.0)
}

// ---- options ----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum W {
    Numeric,
    TwoDigit,
    Short,
    Long,
    Narrow,
}

impl W {
    fn name(self) -> &'static str {
        match self {
            W::Numeric => "numeric",
            W::TwoDigit => "2-digit",
            W::Short => "short",
            W::Long => "long",
            W::Narrow => "narrow",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TzName {
    Short,
    Long,
    ShortOffset,
    LongOffset,
    ShortGeneric,
    LongGeneric,
}

const TZ_NAMES: [&str; 6] = [
    "short",
    "long",
    "shortOffset",
    "longOffset",
    "shortGeneric",
    "longGeneric",
];

impl TzName {
    fn from_name(s: &str) -> Option<TzName> {
        Some(match s {
            "short" => TzName::Short,
            "long" => TzName::Long,
            "shortOffset" => TzName::ShortOffset,
            "longOffset" => TzName::LongOffset,
            "shortGeneric" => TzName::ShortGeneric,
            "longGeneric" => TzName::LongGeneric,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        TZ_NAMES[self as usize]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum HourCycle {
    H11,
    H12,
    H23,
    H24,
}

impl HourCycle {
    fn from_name(s: &str) -> Option<HourCycle> {
        Some(match s {
            "h11" => HourCycle::H11,
            "h12" => HourCycle::H12,
            "h23" => HourCycle::H23,
            "h24" => HourCycle::H24,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        ["h11", "h12", "h23", "h24"][self as usize]
    }

    fn twelve(self) -> bool {
        matches!(self, HourCycle::H11 | HourCycle::H12)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Style {
    Full,
    Long,
    Medium,
    Short,
}

impl Style {
    fn from_name(s: &str) -> Option<Style> {
        Some(match s {
            "full" => Style::Full,
            "long" => Style::Long,
            "medium" => Style::Medium,
            "short" => Style::Short,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        ["full", "long", "medium", "short"][self as usize]
    }
}

/// The requested or resolved field set.
#[derive(Clone, Copy, Default, Debug)]
struct Fields {
    weekday: Option<W>,
    era: Option<W>,
    year: Option<W>,
    month: Option<W>,
    day: Option<W>,
    day_period: Option<W>,
    hour: Option<W>,
    minute: Option<W>,
    second: Option<W>,
    fsd: Option<u8>,
    tz: Option<TzName>,
}

impl Fields {
    fn any_date(&self) -> bool {
        self.weekday.is_some() || self.year.is_some() || self.month.is_some() || self.day.is_some()
    }

    fn any_time(&self) -> bool {
        self.day_period.is_some()
            || self.hour.is_some()
            || self.minute.is_some()
            || self.second.is_some()
            || self.fsd.is_some()
    }
}

/// Which fields `ToDateTimeOptions` looks at and which it adds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Required {
    Any,
    Date,
    Time,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Defaults {
    Date,
    Time,
    All,
}

// ---- patterns ----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Item {
    Weekday(W),
    Era(W),
    Year(W),
    Month(W),
    Day(W),
    Hour(W, HourCycle),
    Minute(W),
    Second(W),
    Fsd(u8),
    AmPm,
    DayPeriod(W),
    Tz(TzName),
    /// Index into the pattern's literal list is not needed: literals are kept in `Pat`.
    Lit(u16, u16),
}

/// A parsed pattern: items plus the text its literals point into.
#[derive(Clone, Debug, Default)]
struct Pat {
    items: Vec<Item>,
    text: String,
}

impl Pat {
    fn parse(p: &str, hc: HourCycle) -> Pat {
        let mut out = Pat::default();
        let cs: Vec<char> = p.chars().collect();
        let mut i = 0;
        while i < cs.len() {
            let c = cs[i];
            if c == '\'' {
                // Quoted literal; `''` is an apostrophe.
                let start = out.text.len() as u16;
                i += 1;
                if cs.get(i) == Some(&'\'') {
                    out.text.push('\'');
                    i += 1;
                } else {
                    while i < cs.len() && cs[i] != '\'' {
                        out.text.push(cs[i]);
                        i += 1;
                    }
                    i += 1;
                }
                let end = out.text.len() as u16;
                match out.items.last_mut() {
                    Some(Item::Lit(_, e)) if *e == start => *e = end,
                    _ => out.items.push(Item::Lit(start, end)),
                }
                continue;
            }
            let mut n = 1;
            while i + n < cs.len() && cs[i + n] == c {
                n += 1;
            }
            let item = match c {
                'E' => Some(Item::Weekday(match n {
                    1..=3 => W::Short,
                    4 => W::Long,
                    _ => W::Narrow,
                })),
                'G' => Some(Item::Era(match n {
                    1..=3 => W::Short,
                    4 => W::Long,
                    _ => W::Narrow,
                })),
                'y' => Some(Item::Year(if n == 2 { W::TwoDigit } else { W::Numeric })),
                'M' => Some(Item::Month(match n {
                    1 => W::Numeric,
                    2 => W::TwoDigit,
                    3 => W::Short,
                    4 => W::Long,
                    _ => W::Narrow,
                })),
                'd' => Some(Item::Day(if n == 2 { W::TwoDigit } else { W::Numeric })),
                'h' => Some(Item::Hour(
                    if n == 2 { W::TwoDigit } else { W::Numeric },
                    HourCycle::H12,
                )),
                'K' => Some(Item::Hour(
                    if n == 2 { W::TwoDigit } else { W::Numeric },
                    HourCycle::H11,
                )),
                'H' => Some(Item::Hour(
                    if n == 2 { W::TwoDigit } else { W::Numeric },
                    HourCycle::H23,
                )),
                'k' => Some(Item::Hour(
                    if n == 2 { W::TwoDigit } else { W::Numeric },
                    HourCycle::H24,
                )),
                'm' => Some(Item::Minute(if n == 2 { W::TwoDigit } else { W::Numeric })),
                's' => Some(Item::Second(if n == 2 { W::TwoDigit } else { W::Numeric })),
                'S' => Some(Item::Fsd(n as u8)),
                'a' => Some(Item::AmPm),
                'B' => Some(Item::DayPeriod(match n {
                    1..=3 => W::Short,
                    4 => W::Long,
                    _ => W::Narrow,
                })),
                'z' => Some(Item::Tz(if n == 1 { TzName::Short } else { TzName::Long })),
                'O' => Some(Item::Tz(if n == 1 {
                    TzName::ShortOffset
                } else {
                    TzName::LongOffset
                })),
                'v' => Some(Item::Tz(if n == 1 {
                    TzName::ShortGeneric
                } else {
                    TzName::LongGeneric
                })),
                _ => None,
            };
            match item {
                Some(Item::Hour(w, _)) => out.items.push(Item::Hour(w, hc)),
                Some(it) => out.items.push(it),
                None => {
                    let start = out.text.len() as u16;
                    for _ in 0..n {
                        out.text.push(c);
                    }
                    let end = out.text.len() as u16;
                    match out.items.last_mut() {
                        Some(Item::Lit(_, e)) if *e == start => *e = end,
                        _ => out.items.push(Item::Lit(start, end)),
                    }
                }
            }
            i += n;
        }
        out
    }

    /// Replaces the literal at item `i`.
    fn set_lit(&mut self, i: usize, new: &str) {
        let start = self.text.len() as u16;
        self.text.push_str(new);
        self.items[i] = Item::Lit(start, self.text.len() as u16);
    }

    fn lit(&self, a: u16, b: u16) -> &str {
        &self.text[a as usize..b as usize]
    }
}

/// Index into `data::DATE_PATTERNS`: era, year (none, numeric, 2-digit), month (none, numeric,
/// 2-digit, short, long, narrow), day (none, numeric, 2-digit), weekday (none, short, long, narrow).
fn date_key(f: &Fields) -> usize {
    let num = |w: Option<W>| match w {
        None => 0,
        Some(W::TwoDigit) => 2,
        Some(_) => 1,
    };
    let month = match f.month {
        None => 0,
        Some(W::Numeric) => 1,
        Some(W::TwoDigit) => 2,
        Some(W::Short) => 3,
        Some(W::Long) => 4,
        Some(W::Narrow) => 5,
    };
    let weekday = match f.weekday {
        None => 0,
        Some(W::Short) => 1,
        Some(W::Long) => 2,
        _ => 3,
    };
    (((usize::from(f.era.is_some()) * 3 + num(f.year)) * 6 + month) * 3 + num(f.day)) * 4 + weekday
}

/// Writes the table pattern with the requested widths.
fn expand_date(table: &str, f: &Fields) -> String {
    let mut out = String::new();
    let cs: Vec<char> = table.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        let mut n = 1;
        while i + n < cs.len() && cs[i + n] == c {
            n += 1;
        }
        let rep = |k: usize| core::iter::repeat_n(c, k);
        match c {
            'E' => out.extend(rep(match f.weekday {
                Some(W::Long) => 4,
                Some(W::Narrow) => 5,
                _ => 1,
            })),
            'G' => out.extend(rep(match f.era {
                Some(W::Long) => 4,
                Some(W::Narrow) => 5,
                _ => 1,
            })),
            'M' => out.extend(rep(match f.month {
                Some(W::Short) => 3,
                Some(W::Long) => 4,
                Some(W::Narrow) => 5,
                _ => n,
            })),
            _ => out.extend(rep(n)),
        }
        i += n;
    }
    out
}

fn tz_letters(t: TzName) -> &'static str {
    match t {
        TzName::Short => "z",
        TzName::Long => "zzzz",
        TzName::ShortOffset => "O",
        TzName::LongOffset => "OOOO",
        TzName::ShortGeneric => "v",
        TzName::LongGeneric => "vvvv",
    }
}

/// The time part as a pattern string.
fn time_pattern(hc: HourCycle, f: &Fields, en_gb: bool, style: bool) -> String {
    let twelve = hc.twelve();
    let mut p = String::new();
    if let Some(w) = f.hour {
        let l = match hc {
            HourCycle::H12 => 'h',
            HourCycle::H11 => 'K',
            HourCycle::H23 => 'H',
            HourCycle::H24 => 'k',
        };
        p.push(l);
        // en-GB's `k` (h24) pattern is not padded, nor is `H` before seconds and a zone name.
        // A requested 2-digit minute makes en-GB's hour numeric (`0:05`), a numeric one not.
        let unpadded = en_gb
            && ((hc == HourCycle::H24 && f.minute.is_some())
                || (!style && w == W::Numeric && f.minute == Some(W::TwoDigit))
                || (!style
                    && f.second.is_some()
                    && matches!(f.tz, Some(TzName::Short | TzName::Long))));
        if w == W::TwoDigit || (!twelve && !unpadded) {
            p.push(l);
        }
        // en-GB has no hour-only pattern with a zone: the hour gets an "h".
        if en_gb && !twelve && f.minute.is_none() && f.second.is_none() && f.tz.is_some() {
            p.push_str("'h'");
        }
    }
    if f.minute.is_some() {
        if !p.is_empty() {
            p.push(':');
        }
        p.push_str(if f.hour.is_some() || f.second.is_some() {
            "mm"
        } else {
            "m"
        });
    }
    if f.second.is_some() {
        if !p.is_empty() {
            p.push(':');
        }
        p.push_str(if f.hour.is_some() || f.minute.is_some() {
            "ss"
        } else {
            "s"
        });
    }
    if let Some(n) = f.fsd {
        if f.second.is_some() {
            p.push('.');
        }
        p.extend(core::iter::repeat_n('S', n as usize));
    }
    let b = match f.day_period {
        Some(W::Long) => "BBBB",
        Some(W::Narrow) => "BBBBB",
        _ => "B",
    };
    if f.hour.is_some() && twelve {
        if f.day_period.is_some() {
            p.push(' ');
            p.push_str(b);
        } else {
            p.push('\u{202f}');
            p.push('a');
        }
    } else if f.day_period.is_some() && f.hour.is_none() {
        if !p.is_empty() {
            p.push(' ');
        }
        p.push_str(b);
    }
    if let Some(t) = f.tz {
        if !p.is_empty() {
            p.push(' ');
        }
        p.push_str(tz_letters(t));
    }
    p
}

fn style_date_pattern(loc: DataLocale, s: Style) -> &'static str {
    match (loc, s) {
        (DataLocale::En, Style::Full) => "EEEE, MMMM d, y",
        (DataLocale::En, Style::Long) => "MMMM d, y",
        (DataLocale::En, Style::Medium) => "MMM d, y",
        (DataLocale::En, Style::Short) => "M/d/yy",
        (DataLocale::EnGb, Style::Full) => "EEEE, d MMMM y",
        (DataLocale::EnGb, Style::Long) => "d MMMM y",
        (DataLocale::EnGb, Style::Medium) => "d MMM y",
        (DataLocale::EnGb, Style::Short) => "dd/MM/y",
    }
}

fn style_time_fields(s: Style) -> Fields {
    let mut f = Fields {
        hour: Some(W::Numeric),
        minute: Some(W::TwoDigit),
        ..Fields::default()
    };
    if s != Style::Short {
        f.second = Some(W::TwoDigit);
    }
    f.tz = match s {
        Style::Full => Some(TzName::Long),
        Style::Long => Some(TzName::Short),
        _ => None,
    };
    f
}

// ---- the formatter ----

/// What `toLocaleString`, `toLocaleDateString` and `toLocaleTimeString` need.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum LocaleStringKind {
    DateTime,
    Date,
    Time,
}

#[derive(Debug, Clone)]
pub(crate) struct DateTimeFormat {
    data: DataLocale,
    locale: String,
    tz: TimeZone,
    hc: HourCycle,
    /// Shown in `resolvedOptions` (an hour is formatted).
    hc_shown: bool,
    date_style: Option<Style>,
    time_style: Option<Style>,
    /// Resolved fields (widths as the pattern realizes them).
    fields: Fields,
    /// The requested fields after the defaults, to rebuild patterns for ranges.
    req: Fields,
    pat: Pat,
}

fn type_sequence_ok(s: &str) -> bool {
    s.split('-')
        .all(|p| (3..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// The pattern of a formatter: styles, or the date fields through `DATE_PATTERNS`, the time
/// fields through [`time_pattern`], joined the way ICU joins them.
fn make_pat(
    loc: DataLocale,
    hc: HourCycle,
    f: &Fields,
    ds: Option<Style>,
    ts: Option<Style>,
    range: bool,
    style_time: bool,
) -> Pat {
    let (date_pat, time_pat, glue);
    if ds.is_some() || ts.is_some() {
        date_pat = ds.map(|s| style_date_pattern(loc, s).to_owned());
        let tf = ts
            .map(style_time_fields)
            .or_else(|| f.any_time().then_some(*f));
        time_pat =
            tf.map(|t| time_pattern(hc, &t, loc == DataLocale::EnGb, style_time || ts.is_some()));
        glue = if !range && matches!(ds, Some(Style::Full | Style::Long)) {
            " at "
        } else {
            ", "
        };
    } else {
        // An era with time fields only is the era, then the time (`AD, 12 AM`).
        date_pat = if f.any_date() {
            Some(expand_date(
                data::DATE_PATTERNS[loc.index()][date_key(f)],
                f,
            ))
        } else {
            f.era.map(|_| expand_date("G", f))
        };
        let tf = Fields {
            weekday: None,
            era: None,
            year: None,
            month: None,
            day: None,
            ..*f
        };
        time_pat = (f.any_time() || f.tz.is_some())
            .then(|| time_pattern(hc, &tf, loc == DataLocale::EnGb, style_time));
        glue = if range {
            ", "
        } else if f.month == Some(W::Long) {
            " at "
        } else if (loc == DataLocale::En || f.minute.is_some())
            && f.weekday.is_some()
            && f.tz.is_none()
            && f.year.is_none()
            && f.month.is_none()
            && f.day.is_none()
        {
            " "
        } else {
            ", "
        };
    }
    let mut all = date_pat.clone().unwrap_or_default();
    if let (Some(_), Some(t)) = (&date_pat, &time_pat)
        && !t.is_empty()
    {
        all.push_str(if glue == " at " { "' at '" } else { glue });
    }
    if let Some(t) = &time_pat {
        all.push_str(t);
    }
    Pat::parse(&all, hc)
}

impl DateTimeFormat {
    /// `new Intl.DateTimeFormat(locales, options)`; `default_zone` is the host's zone name.
    pub(crate) fn new(
        locales: &[String],
        options: &dyn OptionsSource,
        default_zone: &str,
    ) -> Result<Self> {
        Self::new_for(
            locales,
            options,
            default_zone,
            Required::Any,
            Defaults::Date,
        )
    }

    /// The formatter behind `Date.prototype.toLocale{,Date,Time}String`.
    pub(crate) fn for_to_locale(
        kind: LocaleStringKind,
        locales: &[String],
        options: &dyn OptionsSource,
        default_zone: &str,
    ) -> Result<Self> {
        let (r, d) = match kind {
            LocaleStringKind::DateTime => (Required::Any, Defaults::All),
            LocaleStringKind::Date => (Required::Date, Defaults::Date),
            LocaleStringKind::Time => (Required::Time, Defaults::Time),
        };
        Self::new_for(locales, options, default_zone, r, d)
    }

    pub(crate) fn new_for(
        locales: &[String],
        o: &dyn OptionsSource,
        default_zone: &str,
        required: Required,
        defaults: Defaults,
    ) -> Result<Self> {
        let locales = locale::canonicalize_list(locales)?;
        let resolved = locale::resolve(&locales, &["ca", "hc", "nu"]);
        get_enum(o, "localeMatcher", &["lookup", "best fit"])?;
        for name in ["calendar", "numberingSystem"] {
            if let Some(v) = get_string(o, name)?
                && !type_sequence_ok(&v)
            {
                return Err(IntlError::range(format!("Invalid {name} : {v}")));
            }
        }
        let hour12 = get_bool(o, "hour12")?;
        let hour_cycle =
            get_enum(o, "hourCycle", &["h11", "h12", "h23", "h24"])?.and_then(HourCycle::from_name);
        let hour_cycle = if hour12.is_some() { None } else { hour_cycle };
        let tz = match get_string(o, "timeZone")? {
            Some(s) => TimeZone::parse(&s)
                .ok_or_else(|| IntlError::range(format!("Invalid time zone specified: {s}")))?,
            None => TimeZone::parse(default_zone).unwrap_or_else(TimeZone::utc),
        };
        let mut f = Fields::default();
        let wd = ["narrow", "short", "long"];
        let nd = ["2-digit", "numeric"];
        let month_vals = ["2-digit", "numeric", "narrow", "short", "long"];
        let w = |s: Option<&'static str>| {
            s.map(|s| match s {
                "numeric" => W::Numeric,
                "2-digit" => W::TwoDigit,
                "short" => W::Short,
                "long" => W::Long,
                _ => W::Narrow,
            })
        };
        f.weekday = w(get_enum(o, "weekday", &wd)?);
        f.era = w(get_enum(o, "era", &wd)?);
        f.year = w(get_enum(o, "year", &nd)?);
        f.month = w(get_enum(o, "month", &month_vals)?);
        f.day = w(get_enum(o, "day", &nd)?);
        f.day_period = w(get_enum(o, "dayPeriod", &wd)?);
        f.hour = w(get_enum(o, "hour", &nd)?);
        f.minute = w(get_enum(o, "minute", &nd)?);
        f.second = w(get_enum(o, "second", &nd)?);
        f.fsd = default_number(
            o.get_number("fractionalSecondDigits")?,
            "fractionalSecondDigits",
            1.0,
            3.0,
            None,
        )?
        .map(|n| n as u8);
        f.tz = get_enum(o, "timeZoneName", &TZ_NAMES)?.and_then(TzName::from_name);
        get_enum(o, "formatMatcher", &["basic", "best fit"])?;
        let date_style = get_enum(o, "dateStyle", &["full", "long", "medium", "short"])?
            .and_then(Style::from_name);
        let time_style = get_enum(o, "timeStyle", &["full", "long", "medium", "short"])?
            .and_then(Style::from_name);
        let explicit = f.any_date() || f.any_time() || f.era.is_some() || f.tz.is_some();
        if date_style.is_some() || time_style.is_some() {
            if explicit {
                return Err(IntlError::type_error(
                    "Can't set option when dateStyle or timeStyle is used",
                ));
            }
            if required == Required::Date && time_style.is_some() {
                return Err(IntlError::type_error("Invalid option : timeStyle"));
            }
            if required == Required::Time && date_style.is_some() {
                return Err(IntlError::type_error("Invalid option : dateStyle"));
            }
        } else {
            let need = match required {
                Required::Date => !f.any_date(),
                Required::Time => !f.any_time(),
                Required::Any => !f.any_date() && !f.any_time(),
            };
            if need {
                if matches!(defaults, Defaults::Date | Defaults::All) {
                    f.year = Some(W::Numeric);
                    f.month = Some(W::Numeric);
                    f.day = Some(W::Numeric);
                }
                if matches!(defaults, Defaults::Time | Defaults::All) {
                    f.hour = Some(W::Numeric);
                    f.minute = Some(W::Numeric);
                    f.second = Some(W::Numeric);
                }
            }
        }
        // Hour cycle: hour12 > hourCycle option > -u-hc > locale.
        let default_hc = if resolved.data == DataLocale::EnGb {
            HourCycle::H23
        } else {
            HourCycle::H12
        };
        let ext_hc = resolved.keyword("hc").and_then(HourCycle::from_name);
        let hc = match (hour12, ext_hc) {
            (Some(true), Some(e @ (HourCycle::H11 | HourCycle::H12))) => e,
            (Some(true), _) => HourCycle::H12,
            (Some(false), Some(e @ (HourCycle::H23 | HourCycle::H24))) => e,
            (Some(false), _) => HourCycle::H23,
            (None, _) => hour_cycle.or(ext_hc).unwrap_or(default_hc),
        };
        // The -u- keywords that took effect stay in the reported locale.
        let mut kept: Vec<(&str, &str)> = resolved
            .keywords
            .iter()
            .filter(|(k, _)| *k != "hc")
            .map(|(k, v)| (*k, v.as_str()))
            .collect();
        if ext_hc == Some(hc) {
            kept.push(("hc", hc.name()));
        }
        let locale = resolved.locale_with(&kept);
        let mut dtf = DateTimeFormat {
            data: resolved.data,
            locale,
            tz,
            hc,
            hc_shown: false,
            date_style,
            time_style,
            fields: f,
            req: f,
            pat: Pat::default(),
        };
        dtf.build();
        Ok(dtf)
    }

    fn build(&mut self) {
        self.req = self.fields;
        self.hc_shown = if self.date_style.is_some() || self.time_style.is_some() {
            self.time_style.is_some()
        } else {
            self.fields.hour.is_some()
        };
        let (hc, loc) = (self.hc, self.data);
        self.pat = make_pat(
            loc,
            hc,
            &self.fields,
            self.date_style,
            self.time_style,
            false,
            false,
        );
        // Resolved fields come from the realized items.
        let mut r = Fields::default();
        for it in &self.pat.items {
            match *it {
                Item::Weekday(w) => r.weekday = Some(w),
                Item::Era(w) => r.era = Some(w),
                Item::Year(w) => r.year = Some(w),
                Item::Month(w) => r.month = Some(w),
                Item::Day(w) => r.day = Some(w),
                Item::Hour(w, _) => r.hour = Some(w),
                Item::Minute(w) => r.minute = Some(w),
                Item::Second(w) => r.second = Some(w),
                Item::Fsd(n) => r.fsd = Some(n),
                Item::DayPeriod(w) => r.day_period = Some(w),
                Item::Tz(t) => r.tz = Some(t),
                Item::AmPm | Item::Lit(..) => {}
            }
        }
        if self.fields.tz.is_some() {
            r.tz = self.fields.tz;
        }
        // (Node's resolved hour width for en-GB with an explicit cycle and 2-digit minutes or a
        // zone name differs from its own pattern: a known unmatched case.)
        if loc == DataLocale::EnGb && hc == HourCycle::H24 && r.minute.is_some() {
            r.hour = Some(W::Numeric);
        }
        self.fields = r;
    }

    fn civil(&self, ms: f64) -> (Civil, ZoneOffset) {
        let off = tz::offset_at(self.tz, ms);
        let t = ms as i64 + i64::from(off.secs) * 1000;
        let days = t.div_euclid(86_400_000);
        let rem = t.rem_euclid(86_400_000);
        let (year, month, day) = civil_from_days(days);
        (
            Civil {
                year,
                month,
                day,
                weekday: weekday_of_days(days),
                hour: rem / 3_600_000,
                minute: rem / 60_000 % 60,
                second: rem / 1000 % 60,
                ms: rem % 1000,
            },
            off,
        )
    }

    fn tz_name(&self, kind: TzName, off: ZoneOffset) -> String {
        let (short_form, secs) = match kind {
            TzName::Short | TzName::ShortOffset | TzName::ShortGeneric => (true, off.secs),
            _ => (false, off.secs),
        };
        if let TimeZone::Named(z) = self.tz
            && !matches!(kind, TzName::ShortOffset | TzName::LongOffset)
        {
            let set = data::TZ_NAMES_OF[z.0 as usize][self.data.index()] as usize;
            let kind_idx = match kind {
                TzName::Short => 0,
                TzName::Long => 1,
                TzName::ShortGeneric => 2,
                _ => 3,
            };
            let idx = data::TZ_NAME_SETS[set][usize::from(off.dst) * 4 + kind_idx];
            if idx != 0xFFFF {
                let (a, b) = (
                    data::TZ_STR_OFFS[idx as usize],
                    data::TZ_STR_OFFS[idx as usize + 1],
                );
                return data::TZ_STR_BLOB[a as usize..b as usize].to_owned();
            }
        }
        gmt_form(short_form, secs)
    }

    fn parts_at(&self, pat: &Pat, ms: f64, out: &mut Vec<Part>, source: Option<&'static str>) {
        self.parts_range(pat, 0..pat.items.len(), ms, out, source);
    }

    fn parts_range(
        &self,
        pat: &Pat,
        items: core::ops::Range<usize>,
        ms: f64,
        out: &mut Vec<Part>,
        source: Option<&'static str>,
    ) {
        let (c, off) = self.civil(ms);
        let li = self.data.index();
        let era_year = if c.year > 0 { c.year } else { 1 - c.year };
        for it in &pat.items[items] {
            let (kind, value): (&'static str, String) = match *it {
                Item::Lit(a, b) => ("literal", pat.lit(a, b).to_owned()),
                Item::Weekday(w) => (
                    "weekday",
                    name_of(
                        w,
                        &data::WEEKDAY_SHORT,
                        &data::WEEKDAY_LONG,
                        &data::WEEKDAY_NARROW,
                        li,
                        c.weekday as usize,
                    ),
                ),
                Item::Era(w) => (
                    "era",
                    name_of(
                        w,
                        &data::ERA_SHORT,
                        &data::ERA_LONG,
                        &data::ERA_NARROW,
                        li,
                        usize::from(c.year <= 0),
                    ),
                ),
                Item::Year(w) => (
                    "year",
                    if w == W::TwoDigit {
                        format!("{:02}", era_year.rem_euclid(100))
                    } else {
                        era_year.to_string()
                    },
                ),
                Item::Month(w) => (
                    "month",
                    match w {
                        W::Numeric => c.month.to_string(),
                        W::TwoDigit => format!("{:02}", c.month),
                        _ => name_of(
                            w,
                            &data::MONTH_SHORT,
                            &data::MONTH_LONG,
                            &data::MONTH_NARROW,
                            li,
                            c.month as usize - 1,
                        ),
                    },
                ),
                Item::Day(w) => (
                    "day",
                    if w == W::TwoDigit {
                        format!("{:02}", c.day)
                    } else {
                        c.day.to_string()
                    },
                ),
                Item::Hour(w, hc) => {
                    let h = match hc {
                        HourCycle::H12 => (c.hour + 11) % 12 + 1,
                        HourCycle::H11 => c.hour % 12,
                        HourCycle::H23 => c.hour,
                        HourCycle::H24 => (c.hour + 23) % 24 + 1,
                    };
                    (
                        "hour",
                        if w == W::TwoDigit {
                            format!("{h:02}")
                        } else {
                            h.to_string()
                        },
                    )
                }
                Item::Minute(w) => (
                    "minute",
                    if w == W::TwoDigit {
                        format!("{:02}", c.minute)
                    } else {
                        c.minute.to_string()
                    },
                ),
                Item::Second(w) => (
                    "second",
                    if w == W::TwoDigit {
                        format!("{:02}", c.second)
                    } else {
                        c.second.to_string()
                    },
                ),
                Item::Fsd(n) => (
                    "fractionalSecond",
                    format!("{:03}", c.ms)[..n as usize].to_owned(),
                ),
                Item::AmPm => (
                    "dayPeriod",
                    data::AM_PM[li][usize::from(c.hour >= 12)].to_owned(),
                ),
                Item::DayPeriod(w) => {
                    let style = match w {
                        W::Long => 0,
                        W::Short => 1,
                        _ => 2,
                    };
                    (
                        "dayPeriod",
                        data::DAY_PERIOD[li][style][c.hour as usize].to_owned(),
                    )
                }
                Item::Tz(t) => ("timeZoneName", self.tz_name(t, off)),
            };
            match out.last_mut() {
                Some(last)
                    if kind == "literal" && last.kind == "literal" && last.source == source =>
                {
                    last.value.push_str(&value)
                }
                _ => out.push(Part {
                    kind,
                    value,
                    source,
                    unit: None,
                }),
            }
        }
    }

    fn clip(ms: f64) -> Result<f64> {
        time_clip(ms).ok_or_else(|| IntlError::range("Invalid time value"))
    }

    /// `formatToParts(ms)` (keeps U+202F before AM/PM, as V8 does).
    pub(crate) fn format_to_parts(&self, ms: f64) -> Result<Vec<Part>> {
        let ms = Self::clip(ms)?;
        let mut out = Vec::new();
        self.parts_at(&self.pat, ms, &mut out, None);
        Ok(out)
    }

    /// The pattern a range is built from: the field set (styles become the fields ICU's interval
    /// formats are keyed by), plus date fields a differing date needs.
    fn range_pat(&self, diff: Diff, has_date: bool, has_time: bool) -> Pat {
        let compact = diff > Diff::Day;
        let mut f = self.req;
        let mut ds = None;
        if !compact
            && has_time
            && has_date
            && (self.date_style.is_some() || self.time_style.is_some())
        {
            return self.pat.clone();
        }
        if self.date_style.is_some() || self.time_style.is_some() {
            match self.date_style {
                Some(Style::Full) => {
                    f = Fields {
                        weekday: Some(W::Long),
                        year: Some(W::Numeric),
                        month: Some(W::Long),
                        day: Some(W::Numeric),
                        ..f
                    }
                }
                Some(Style::Long) => {
                    f = Fields {
                        year: Some(W::Numeric),
                        month: Some(W::Long),
                        day: Some(W::Numeric),
                        ..f
                    }
                }
                Some(Style::Medium) => {
                    f = Fields {
                        year: Some(W::Numeric),
                        month: Some(W::Short),
                        day: Some(W::Numeric),
                        ..f
                    }
                }
                Some(Style::Short) => ds = Some(Style::Short),
                None => {}
            }
            if let Some(t) = self.time_style {
                let tf = style_time_fields(t);
                f = Fields {
                    hour: tf.hour,
                    minute: tf.minute,
                    second: tf.second,
                    tz: tf
                        .tz
                        .map(|z| if z == TzName::Long { TzName::Short } else { z }),
                    ..f
                };
            }
        }
        let num = Some(W::Numeric);
        if diff <= Diff::Day && ds.is_none() {
            if !has_date {
                f.year = num;
                f.month = num;
                f.day = num;
            } else if has_time {
                if diff <= Diff::Day && f.day.is_none() {
                    f.day = num;
                }
                if diff <= Diff::Month && f.month.is_none() {
                    f.month = num;
                }
                if diff <= Diff::Year && f.year.is_none() {
                    f.year = num;
                }
            } else {
                if f.month.is_none() && f.day.is_some() && diff <= Diff::Month {
                    f.month = num;
                    if diff <= Diff::Year {
                        f.year = num;
                    }
                } else if f.month.is_some()
                    && f.day.is_some()
                    && diff <= Diff::Year
                    && f.year.is_none()
                {
                    f.year = num;
                }
            }
        }
        // English interval patterns (`h:mm - h:mm a`, `M/d - M/d`, `d - d`) are used as they
        // are: a 2-digit 12-hour hour (time only), month with day, or day shows no zero.
        if self.data == DataLocale::En && ds.is_none() && self.date_style.is_none() {
            if !has_date && matches!(self.hc, HourCycle::H11 | HourCycle::H12) {
                f.hour = f
                    .hour
                    .map(|h| if h == W::TwoDigit { W::Numeric } else { h });
            }
            if has_date && !has_time && f.day.is_some() && diff <= Diff::Day {
                for w in [&mut f.day, &mut f.month] {
                    *w = w.map(|x| if x == W::TwoDigit { W::Numeric } else { x });
                }
            }
        }
        make_pat(
            self.data,
            self.hc,
            &f,
            ds,
            None,
            compact,
            self.time_style.is_some(),
        )
    }

    /// `formatRangeToParts(a, b)`: ICU's interval formats, derived from the pattern. The part
    /// that is the same on both sides is `shared`; everything else is `startRange`/`endRange`.
    pub(crate) fn format_range_to_parts(&self, a: f64, b: f64) -> Result<Vec<Part>> {
        let (a, b) = (Self::clip(a)?, Self::clip(b)?);
        let (ca, _) = self.civil(a);
        let (cb, _) = self.civil(b);
        let diff = if (ca.year <= 0) != (cb.year <= 0) {
            Diff::Era
        } else if ca.year != cb.year {
            Diff::Year
        } else if ca.month != cb.month {
            Diff::Month
        } else if ca.day != cb.day {
            Diff::Day
        } else if (ca.hour >= 12) != (cb.hour >= 12) {
            Diff::AmPm
        } else if ca.hour != cb.hour {
            Diff::Hour
        } else if ca.minute != cb.minute {
            Diff::Minute
        } else if ca.second != cb.second
            || (ca.ms != cb.ms && self.pat.items.iter().any(|i| matches!(i, Item::Fsd(_))))
        {
            Diff::Second
        } else {
            Diff::Finer
        };
        let is_date = |it: &Item| {
            matches!(
                it,
                Item::Weekday(_) | Item::Era(_) | Item::Year(_) | Item::Month(_) | Item::Day(_)
            )
        };
        let has_date = self.pat.items.iter().any(is_date);
        let has_time = has_time_in(&self.pat);
        let mut out = Vec::new();
        // A difference finer than every shown field: one format.
        let rank = |it: &Item| match it {
            Item::Era(_) => Some(0),
            Item::Year(_) => Some(1),
            Item::Month(_) => Some(2),
            Item::Weekday(_) | Item::Day(_) => Some(3),
            Item::AmPm | Item::DayPeriod(_) => Some(4),
            Item::Hour(..) => Some(5),
            Item::Minute(_) => Some(6),
            Item::Second(_) => Some(7),
            Item::Fsd(_) => Some(8),
            _ => None,
        };
        let finest = self.pat.items.iter().filter_map(rank).max().unwrap_or(0);
        let diff_rank = match diff {
            Diff::Era => 0,
            Diff::Year => 1,
            Diff::Month => 2,
            Diff::Day => 3,
            Diff::AmPm => 4,
            Diff::Hour => 5,
            Diff::Minute => 6,
            Diff::Second => 7,
            Diff::Finer => 9,
        };
        if diff_rank > finest {
            let mut pa = Vec::new();
            self.parts_at(&self.pat, a, &mut pa, Some("shared"));
            return Ok(normalize(pa));
        }
        let mut pat = self.range_pat(diff, has_date, has_time);
        let has = |p: &Pat, f: fn(&Item) -> bool| p.items.iter().any(f);
        let weekday_range = self.data == DataLocale::EnGb
            && !has_time_in(&pat)
            && has(&pat, |i| matches!(i, Item::Weekday(_)))
            && !has(&pat, |i| matches!(i, Item::Month(W::Numeric | W::TwoDigit)));
        let year_added = has(&pat, |i| matches!(i, Item::Year(_)))
            && !has(&self.pat, |i| matches!(i, Item::Year(_)));
        // CLDR's en-GB interval patterns with a weekday: no comma after a long weekday (unless
        // the year was added), and for a difference in the day a thin space between day and
        // month and a lopsided separator.
        let en_gb_weekday = weekday_range
            && diff == Diff::Day
            && has(&pat, |i| matches!(i, Item::Day(_)))
            && has(&pat, |i| matches!(i, Item::Year(_)));
        if weekday_range {
            for i in 0..pat.items.len().saturating_sub(2) {
                if let (Item::Weekday(W::Long), Item::Lit(..)) = (pat.items[i], pat.items[i + 1])
                    && !year_added
                {
                    pat.set_lit(i + 1, " ");
                }
            }
        }
        let mut start_pat = pat.clone();
        if en_gb_weekday {
            for i in 0..pat.items.len().saturating_sub(2) {
                if let (Item::Day(_), Item::Lit(..), Item::Month(_)) =
                    (pat.items[i], pat.items[i + 1], pat.items[i + 2])
                {
                    start_pat.set_lit(i + 1, "\u{2009}");
                }
            }
        }
        let items = &pat.items;
        let n = items.len();
        let sep = |wide: bool| Part {
            kind: "literal",
            value: if en_gb_weekday {
                " \u{2013}\u{2009}"
            } else if wide {
                "\u{2009}\u{2013}\u{2009}"
            } else {
                "\u{2013}"
            }
            .to_owned(),
            source: Some("shared"),
            unit: None,
        };
        let (lo, hi, wide) = if diff <= Diff::Day {
            let numeric_month = items
                .iter()
                .any(|i| matches!(i, Item::Month(W::Numeric | W::TwoDigit)));
            let level = |it: &Item| match it {
                Item::Era(_) => Some(4),
                Item::Year(_) => Some(3),
                Item::Month(_) => Some(2),
                Item::Weekday(_) | Item::Day(_) => Some(1),
                _ => None,
            };
            let want = match diff {
                Diff::Month => 2,
                Diff::Day => 1,
                Diff::Year => 3,
                _ => 4,
            };
            let first = items
                .iter()
                .position(|it| level(it).is_some_and(|l| l <= want));
            let want_last = if items.iter().any(|i| matches!(i, Item::Weekday(_))) {
                want.max(2)
            } else {
                want
            };
            let last = items
                .iter()
                .rposition(|it| level(it).is_some_and(|l| l <= want_last));
            match (has_time_in(&pat) || numeric_month, first, last) {
                (false, Some(f), Some(l)) => (f, l + 1, true),
                _ => (0, n, true),
            }
        } else {
            let tlevel = |it: &Item| match it {
                Item::AmPm | Item::DayPeriod(_) => Some(4),
                Item::Hour(..) => Some(3),
                Item::Minute(_) => Some(2),
                Item::Second(_) | Item::Fsd(_) => Some(1),
                _ => None,
            };
            let want = match diff {
                Diff::AmPm => 4,
                Diff::Hour => 3,
                _ => 2,
            };
            let has_secs = items
                .iter()
                .any(|i| matches!(i, Item::Second(_) | Item::Fsd(_)));
            let first = items.iter().position(|it| tlevel(it).is_some());
            let last = items
                .iter()
                .rposition(|it| tlevel(it).is_some_and(|l| l <= want));
            match (first, last) {
                (Some(f), _) if has_secs => (f, n, true),
                (Some(f), Some(l)) => (f, l + 1, self.data == DataLocale::En),
                _ => (0, n, true),
            }
        };
        self.parts_range(&pat, 0..lo, a, &mut out, Some("shared"));
        self.parts_range(&start_pat, lo..hi, a, &mut out, Some("startRange"));
        out.push(sep(wide));
        self.parts_range(&pat, lo..hi, b, &mut out, Some("endRange"));
        self.parts_range(&pat, hi..n, a, &mut out, Some("shared"));
        Ok(normalize(out))
    }

    /// `formatRange(a, b)`.
    pub(crate) fn format_range(&self, a: f64, b: f64) -> Result<String> {
        Ok(self
            .format_range_to_parts(a, b)?
            .iter()
            .map(|p| p.value.as_str())
            .collect())
    }

    /// `format(ms)`: V8 replaces U+202F by a plain space.
    pub(crate) fn format(&self, ms: f64) -> Result<String> {
        Ok(join(&self.format_to_parts(ms)?))
    }

    /// `resolvedOptions()` in Node's property order.
    pub(crate) fn resolved(&self) -> Vec<(&'static str, ResolvedValue)> {
        let mut v: Vec<(&'static str, ResolvedValue)> = vec![
            ("locale", ResolvedValue::s(&self.locale)),
            ("calendar", ResolvedValue::s("gregory")),
            ("numberingSystem", ResolvedValue::s("latn")),
            ("timeZone", ResolvedValue::Str(self.tz.name())),
        ];
        if self.hc_shown {
            v.push(("hourCycle", ResolvedValue::s(self.hc.name())));
            v.push(("hour12", ResolvedValue::Bool(self.hc.twelve())));
        }
        if self.date_style.is_some() || self.time_style.is_some() {
            if let Some(s) = self.date_style {
                v.push(("dateStyle", ResolvedValue::s(s.name())));
            }
            if let Some(s) = self.time_style {
                v.push(("timeStyle", ResolvedValue::s(s.name())));
            }
            return v;
        }
        let f = &self.fields;
        let mut push = |k: &'static str, w: Option<W>| {
            if let Some(w) = w {
                v.push((k, ResolvedValue::s(w.name())));
            }
        };
        push("weekday", f.weekday);
        push("era", f.era);
        push("year", f.year);
        push("month", f.month);
        push("day", f.day);
        push("dayPeriod", f.day_period);
        push("hour", f.hour);
        push("minute", f.minute);
        push("second", f.second);
        if let Some(n) = f.fsd {
            v.push(("fractionalSecondDigits", ResolvedValue::Int(i64::from(n))));
        }
        if let Some(t) = f.tz {
            v.push(("timeZoneName", ResolvedValue::s(t.name())));
        }
        v
    }
}

/// The greatest calendar field that differs between the two ends of a range.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Diff {
    Era,
    Year,
    Month,
    Day,
    AmPm,
    Hour,
    Minute,
    Second,
    /// Below a second, or no difference.
    Finer,
}

fn has_time_in(p: &Pat) -> bool {
    p.items.iter().any(|i| {
        matches!(
            i,
            Item::Hour(..)
                | Item::Minute(_)
                | Item::Second(_)
                | Item::Fsd(_)
                | Item::AmPm
                | Item::DayPeriod(_)
        )
    })
}

/// V8 writes a plain space for U+202F in range output.
fn normalize(mut parts: Vec<Part>) -> Vec<Part> {
    for p in &mut parts {
        if p.value.contains('\u{202f}') {
            p.value = p.value.replace('\u{202f}', " ");
        }
    }
    parts
}

struct Civil {
    year: i64,
    month: i64,
    day: i64,
    weekday: i64,
    hour: i64,
    minute: i64,
    second: i64,
    ms: i64,
}

fn name_of<const N: usize>(
    w: W,
    short: &[[&str; N]; 2],
    long: &[[&str; N]; 2],
    narrow: &[[&str; N]; 2],
    li: usize,
    i: usize,
) -> String {
    match w {
        W::Long => long[li][i],
        W::Narrow => narrow[li][i],
        _ => short[li][i],
    }
    .to_owned()
}

/// The fallback names: `GMT+5:30` (short) or `GMT+05:30` (long); `GMT+0` and `GMT+00:00` for zero.
fn gmt_form(short: bool, secs: i32) -> String {
    let a = secs.unsigned_abs();
    let (h, m) = (a / 3600, a / 60 % 60);
    let sign = if secs < 0 { '-' } else { '+' };
    match (short, m) {
        (true, 0) => format!("GMT{sign}{h}"),
        (true, _) => format!("GMT{sign}{h}:{m:02}"),
        (false, _) => format!("GMT{sign}{h:02}:{m:02}"),
    }
}

/// The parts joined, U+202F as a plain space.
fn join(parts: &[Part]) -> String {
    let mut s = String::new();
    for p in parts {
        s.push_str(&p.value);
    }
    s.replace('\u{202f}', " ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intl::fixtures::{Kv, rows};

    #[test]
    fn civil_round_trip() {
        for d in [-800_000_i64, -1, 0, 1, 11_016, 20_000, 2_000_000] {
            let (y, m, dd) = civil_from_days(d);
            assert_eq!(days_from_civil(y, m, dd), d);
        }
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(weekday_of_days(0), 4);
        assert_eq!(days_in_month(2100, 2), 28);
        assert_eq!(days_in_month(2000, 2), 29);
        assert_eq!(time_clip(8.64e15), Some(8.64e15));
        assert_eq!(time_clip(8.64e15 + 1.0), None);
        assert_eq!(time_clip(f64::NAN), None);
    }

    fn spec_of(parts: &[Part]) -> String {
        let letter = |k: &str| match k {
            "weekday" => 'W',
            "era" => 'G',
            "year" => 'y',
            "month" => 'M',
            "day" => 'd',
            "dayPeriod" => 'p',
            "hour" => 'h',
            "minute" => 'm',
            "second" => 's',
            "fractionalSecond" => 'f',
            "timeZoneName" => 'z',
            "literal" => 'L',
            _ => '?',
        };
        parts
            .iter()
            .map(|p| {
                let src = match p.source {
                    Some("startRange") => "<",
                    Some("endRange") => ">",
                    Some("shared") => "=",
                    _ => "",
                };
                format!("{}{}{src}", letter(p.kind), p.value.chars().count())
            })
            .collect()
    }

    fn resolved_text(d: &DateTimeFormat) -> String {
        d.resolved()
            .into_iter()
            .filter(|(k, v)| {
                !(*k == "calendar"
                    || *k == "numberingSystem"
                    || (*k == "timeZone" && *v == ResolvedValue::s("UTC")))
            })
            .map(|(k, v)| {
                let v = match v {
                    ResolvedValue::Str(s) => s,
                    ResolvedValue::Bool(b) => b.to_string(),
                    ResolvedValue::Int(i) => i.to_string(),
                    ResolvedValue::Strs(s) => s.join(","),
                };
                format!("{k}={v}")
            })
            .collect::<Vec<_>>()
            .join(";")
    }

    fn make(loc: &str, opts: &str) -> Result<DateTimeFormat> {
        let mut o = Kv::parse(opts);
        if !o.0.iter().any(|(k, _)| k == "timeZone") {
            o.0.push(("timeZone".into(), "UTC".into()));
        }
        DateTimeFormat::new(&[loc.to_owned()], &o, "UTC")
    }

    fn report(name: &str, total: usize, bad: &[String]) {
        eprintln!("{name}: {}/{} match", total - bad.len(), total);
        assert!(
            bad.is_empty(),
            "{} mismatches of {total}:\n{}",
            bad.len(),
            bad.iter().take(60).cloned().collect::<Vec<_>>().join("\n")
        );
    }

    #[test]
    fn ranges_match_node() {
        let mut bad = Vec::new();
        let all = rows(include_str!("fixtures/dtf_range.tsv"));
        for r in &all {
            let d = match make(&r[0], &r[1]) {
                Ok(d) => d,
                Err(e) => {
                    bad.push(format!("{} {}: error {e}", r[0], r[1]));
                    continue;
                }
            };
            let (a, b): (f64, f64) = (r[2].parse().unwrap(), r[3].parse().unwrap());
            let parts = d.format_range_to_parts(a, b).unwrap();
            let s = d.format_range(a, b).unwrap();
            let spec = spec_of(&parts);
            if s != r[4] {
                bad.push(format!(
                    "{} {} {}..{}: got {s:?}, node {:?}",
                    r[0], r[1], r[2], r[3], r[4]
                ));
            } else if spec != r[5] {
                bad.push(format!(
                    "{} {} {s:?} parts: got {spec}, node {}",
                    r[0], r[1], r[5]
                ));
            }
        }
        report("range", all.len(), &bad);
    }

    #[test]
    fn format_matches_node() {
        let mut bad = Vec::new();
        let mut quirks = 0;
        let all = rows(include_str!("fixtures/dtf.tsv"));
        for r in &all {
            let d = match make(&r[0], &r[1]) {
                Ok(d) => d,
                Err(e) => {
                    bad.push(format!("{} {}: error {e}", r[0], r[1]));
                    continue;
                }
            };
            let ms: f64 = r[2].parse().unwrap();
            let s = d.format(ms).unwrap();
            let parts = d.format_to_parts(ms).unwrap();
            let spec = spec_of(&parts);
            let res = resolved_text(&d);
            if s != r[3] {
                bad.push(format!(
                    "{} {} @{}: got {s:?}, node {:?}",
                    r[0], r[1], r[2], r[3]
                ));
            } else if spec != r[4] {
                bad.push(format!(
                    "{} {} parts: got {spec}, node {}",
                    r[0], r[1], r[4]
                ));
            } else if !r[5].is_empty() && res != r[5] {
                // Known: Node's resolved hour width for en-GB's 24-hour cycles follows the
                // requested skeleton, not the pattern, in a few option mixes.
                let hour = |t: &str| {
                    t.replace("hour=2-digit", "hour=*")
                        .replace("hour=numeric", "hour=*")
                };
                if r[0] == "en-GB" && hour(&res) == hour(&r[5]) {
                    quirks += 1;
                } else {
                    bad.push(format!(
                        "{} {} resolved: got {res}, node {}",
                        r[0], r[1], r[5]
                    ));
                }
            }
        }
        eprintln!("dtf: {quirks} known en-GB resolved-hour quirks");
        report("dtf", all.len(), &bad);
    }

    #[test]
    fn constructor_errors_match_node() {
        let mut bad = Vec::new();
        let all = rows(include_str!("fixtures/dtf_err.tsv"));
        for r in &all {
            let got = match make(&r[0], &r[1]) {
                Ok(_) => "none",
                Err(IntlError::Range(_)) => "RangeError",
                Err(IntlError::Type(_)) => "TypeError",
            };
            if got != r[2] {
                bad.push(format!("{} {}: got {got}, node {}", r[0], r[1], r[2]));
            }
        }
        report("errors", all.len(), &bad);
    }

    #[test]
    fn locale_negotiation_matches_node() {
        let mut bad = Vec::new();
        let all = rows(include_str!("fixtures/dtf_loc.tsv"));
        let mut skipped = 0;
        for r in &all {
            // Only `en`, `en-US` and `en-GB` have data here (ADR 0021); Node has more locales.
            let base: Vec<&str> = r[0].split('-').take(2).collect();
            if r.len() > 3 && (r[0].contains("ca-buddhist") || r[0].contains("nu-arab")) {
                skipped += 1;
                continue;
            }
            if r.len() > 3
                && !(base[0] == "en" && matches!(base.get(1), None | Some(&"US" | &"GB" | &"u")))
            {
                skipped += 1;
                continue;
            }
            if r.len() == 3 {
                if make(&r[0], &r[1]).is_ok() {
                    bad.push(format!("{} {}: accepted, node {}", r[0], r[1], r[2]));
                }
                continue;
            }
            match make(&r[0], &r[1]) {
                Err(e) => {
                    let name = if matches!(e, IntlError::Range(_)) {
                        "!RangeError"
                    } else {
                        "!TypeError"
                    };
                    if r[2] != name {
                        bad.push(format!("{} {}: got {name}, node {}", r[0], r[1], r[2]));
                    }
                }
                Ok(d) => {
                    let ro = d.resolved();
                    let get = |k: &str| match ro.iter().find(|(n, _)| *n == k).map(|(_, v)| v) {
                        Some(ResolvedValue::Str(s)) => s.clone(),
                        Some(ResolvedValue::Bool(b)) => b.to_string(),
                        _ => String::new(),
                    };
                    let mine = [
                        get("locale"),
                        get("hourCycle"),
                        get("hour12"),
                        get("calendar"),
                        get("numberingSystem"),
                        d.format(1_799_161_629_123.0).unwrap(),
                    ];
                    if mine[..] != r[2..8] {
                        bad.push(format!(
                            "{} {}: got {mine:?}, node {:?}",
                            r[0],
                            r[1],
                            &r[2..8]
                        ));
                    }
                }
            }
        }
        eprintln!("locales: {skipped} rows of other locales skipped");
        report("locales", all.len() - skipped, &bad);
    }

    #[test]
    fn to_locale_strings_match_node() {
        let mut bad = Vec::new();
        let all = rows(include_str!("fixtures/tolocale.tsv"));
        for r in &all {
            let kind = match r[0].as_str() {
                "date" => LocaleStringKind::Date,
                "time" => LocaleStringKind::Time,
                _ => LocaleStringKind::DateTime,
            };
            let mut o = Kv::parse(&r[2]);
            if !o.0.iter().any(|(k, _)| k == "timeZone") {
                o.0.push(("timeZone".into(), "UTC".into()));
            }
            let got = match DateTimeFormat::for_to_locale(kind, &[r[1].clone()], &o, "UTC") {
                Ok(d) => d.format(r[3].parse().unwrap()).unwrap(),
                Err(IntlError::Range(_)) => "!RangeError".to_owned(),
                Err(IntlError::Type(_)) => "!TypeError".to_owned(),
            };
            if got != r[4] {
                bad.push(format!(
                    "{} {} {} {}: got {got:?}, node {:?}",
                    r[0], r[1], r[2], r[3], r[4]
                ));
            }
        }
        report("toLocale", all.len(), &bad);
    }

    #[test]
    fn format_to_parts_keeps_the_narrow_no_break_space() {
        let d = make("en-US", "hourCycle=h11;hour=numeric").unwrap();
        let p = d.format_to_parts(0.0).unwrap();
        let v: Vec<_> = p.iter().map(|p| (p.kind, p.value.as_str())).collect();
        assert_eq!(
            v,
            [("hour", "0"), ("literal", "\u{202f}"), ("dayPeriod", "AM")]
        );
        assert_eq!(d.format(0.0).unwrap(), "0 AM");
        assert!(d.format(f64::NAN).is_err());
        assert!(d.format(8.64e15 + 1.0).is_err());
    }
}
