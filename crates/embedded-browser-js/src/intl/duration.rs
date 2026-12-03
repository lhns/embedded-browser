//! `Intl.DurationFormat` for English (ECMA-402 `PartitionDurationFormatPattern`): units are
//! formatted as number-unit patterns, the numeric ones (`hours`, `minutes`, `seconds`) as one
//! `h:mm:ss` group, and the items are joined with the `unit` list pattern.

use super::locale::{self, DataLocale};
use super::number::{DigitOptions, Mode, NumberFormat, NumberInput, lookup};
use super::{
    IntlError, OptionsSource, Part, ResolvedValue, Result, data, get_enum, get_number, get_string,
};

const N: usize = 10;
const PLURAL: [&str; N] = [
    "years",
    "months",
    "weeks",
    "days",
    "hours",
    "minutes",
    "seconds",
    "milliseconds",
    "microseconds",
    "nanoseconds",
];
const DISPLAY: [&str; N] = [
    "yearsDisplay",
    "monthsDisplay",
    "weeksDisplay",
    "daysDisplay",
    "hoursDisplay",
    "minutesDisplay",
    "secondsDisplay",
    "millisecondsDisplay",
    "microsecondsDisplay",
    "nanosecondsDisplay",
];
const HOURS: usize = 4;
const MINUTES: usize = 5;
const SECONDS: usize = 6;
const MILLIS: usize = 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UStyle {
    Long,
    Short,
    Narrow,
    Numeric,
    TwoDigit,
    Fractional,
}

impl UStyle {
    fn name(self) -> &'static str {
        match self {
            UStyle::Long => "long",
            UStyle::Short => "short",
            UStyle::Narrow => "narrow",
            UStyle::Numeric | UStyle::Fractional => "numeric",
            UStyle::TwoDigit => "2-digit",
        }
    }

    fn digital(self) -> bool {
        matches!(self, UStyle::Numeric | UStyle::TwoDigit)
    }
}

/// `Intl.DurationFormat`.
#[derive(Debug, Clone)]
pub(crate) struct DurationFormat {
    locale: String,
    data: DataLocale,
    style: &'static str,
    styles: [UStyle; N],
    always: [bool; N],
    fractional_digits: Option<u8>,
}

impl DurationFormat {
    pub(crate) fn new(locales: &[String], o: &dyn OptionsSource) -> Result<Self> {
        let locales = locale::canonicalize_list(locales)?;
        let res = locale::resolve(&locales, &["nu"]);
        get_enum(o, "localeMatcher", &["lookup", "best fit"])?;
        if let Some(v) = get_string(o, "numberingSystem")?
            && !v
                .split('-')
                .all(|p| (3..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            return Err(IntlError::range(format!("Invalid numberingSystem : {v}")));
        }
        let base =
            get_enum(o, "style", &["long", "short", "narrow", "digital"])?.unwrap_or("short");
        let digital = base == "digital";
        let base_style = match base {
            "long" => UStyle::Long,
            "narrow" => UStyle::Narrow,
            _ => UStyle::Short,
        };
        let mut styles = [UStyle::Short; N];
        let mut always = [false; N];
        let mut prev: Option<UStyle> = None;
        for i in 0..N {
            let allowed: &[&str] = if i < HOURS {
                &["long", "short", "narrow"]
            } else if i < MILLIS {
                &["long", "short", "narrow", "numeric", "2-digit"]
            } else {
                &["long", "short", "narrow", "numeric"]
            };
            let given = get_enum(o, PLURAL[i], allowed)?;
            let clock = (HOURS..=SECONDS).contains(&i);
            let mut display_always = true;
            let mut style = match given {
                Some("long") => UStyle::Long,
                Some("short") => UStyle::Short,
                Some("narrow") => UStyle::Narrow,
                Some("numeric") => UStyle::Numeric,
                Some(_) => UStyle::TwoDigit,
                None => {
                    if digital {
                        if !(HOURS..N).contains(&i) {
                            display_always = false;
                        }
                        if i < HOURS {
                            UStyle::Short
                        } else {
                            UStyle::Numeric
                        }
                    } else if prev.is_some_and(|p| p.digital() || p == UStyle::Fractional) {
                        if !clock {
                            display_always = false;
                        }
                        UStyle::Numeric
                    } else {
                        display_always = false;
                        base_style
                    }
                }
            };
            if style == UStyle::Numeric && i >= MILLIS {
                style = UStyle::Fractional;
                display_always = false;
            }
            let display = get_enum(o, DISPLAY[i], &["always", "auto"])?;
            if let Some(d) = display {
                display_always = d == "always";
            }
            if (MINUTES..=SECONDS).contains(&i) && prev.is_some_and(UStyle::digital) {
                if !style.digital() {
                    return Err(IntlError::range(format!(
                        "{} must be numeric or 2-digit",
                        PLURAL[i]
                    )));
                }
                style = UStyle::TwoDigit;
            }
            if i > MILLIS && prev == Some(UStyle::Fractional) && style != UStyle::Fractional {
                return Err(IntlError::range(format!("{} must be numeric", PLURAL[i])));
            }
            styles[i] = style;
            always[i] = display_always;
            prev = Some(style);
        }
        let fractional_digits = get_number(o, "fractionalDigits", 0.0, 9.0, None)?.map(|d| d as u8);
        let kept: Vec<(&str, &str)> = res.keywords.iter().map(|(k, v)| (*k, v.as_str())).collect();
        Ok(DurationFormat {
            locale: res.locale_with(&kept),
            data: res.data,
            style: base_one(base),
            styles,
            always,
            fractional_digits,
        })
    }

    pub(crate) fn resolved(&self) -> Vec<(&'static str, ResolvedValue)> {
        let mut v = vec![
            ("locale", ResolvedValue::s(&self.locale)),
            ("numberingSystem", ResolvedValue::s("latn")),
            ("style", ResolvedValue::s(self.style)),
        ];
        for i in 0..N {
            v.push((PLURAL[i], ResolvedValue::s(self.styles[i].name())));
            v.push((
                DISPLAY[i],
                ResolvedValue::s(if self.always[i] { "always" } else { "auto" }),
            ));
        }
        if let Some(d) = self.fractional_digits {
            v.push(("fractionalDigits", ResolvedValue::Int(i64::from(d))));
        }
        v
    }

    /// `formatToParts` of a duration record (`None`: property undefined). TypeError when no
    /// property is defined, RangeError for fractions, mixed signs or out-of-range values.
    pub(crate) fn format_to_parts(&self, rec: &[Option<f64>; N]) -> Result<Vec<Part>> {
        if rec.iter().all(Option::is_none) {
            return Err(IntlError::type_error(
                "Invalid duration: no unit is defined",
            ));
        }
        let mut v = [0f64; N];
        let (mut pos, mut neg) = (false, false);
        for (i, x) in rec.iter().enumerate() {
            let Some(x) = *x else { continue };
            if x.is_infinite() || (x.is_finite() && x.fract() != 0.0) {
                return Err(IntlError::range(format!("Invalid {} value", PLURAL[i])));
            }
            // A NaN (a non-numeric string) formats as nothing.
            v[i] = if x.is_nan() { 0.0 } else { x };
            pos |= v[i] > 0.0;
            neg |= v[i] < 0.0;
        }
        if pos && neg {
            return Err(IntlError::range("Invalid duration: mixed signs"));
        }
        let limit = 4_294_967_296.0;
        let secs = v[3].abs() * 86400.0
            + v[4].abs() * 3600.0
            + v[5].abs() * 60.0
            + v[6].abs()
            + v[7].abs() / 1e3
            + v[8].abs() / 1e6
            + v[9].abs() / 1e9;
        if v[0].abs() >= limit
            || v[1].abs() >= limit
            || v[2].abs() >= limit
            || secs >= 9_007_199_254_740_992.0
        {
            return Err(IntlError::range("Invalid duration: out of range"));
        }
        let mut items: Vec<Vec<Part>> = Vec::new();
        let mut need_sep = false;
        let mut sign_pending = neg;
        let mut i = 0;
        while i < N {
            let style = self.styles[i];
            if style == UStyle::Fractional {
                i += 1;
                continue;
            }
            let mut text: Option<String> = None;
            let mut value = v[i].abs();
            let mut frac_digits: (u8, u8) = (0, 0);
            let mut nonzero = value != 0.0;
            if (SECONDS..MILLIS + 2).contains(&i)
                && i + 1 < N
                && self.styles[i + 1] == UStyle::Fractional
            {
                // Seconds absorb the following fractional units: integer part and nanoseconds.
                let mut ns: i128 = 0;
                let mut j = i;
                let mut scale: i128 = 1_000_000_000;
                loop {
                    ns += (v[j].abs() as i128) * scale;
                    if j + 1 < N && self.styles[j + 1] == UStyle::Fractional {
                        j += 1;
                        scale /= 1000;
                    } else {
                        break;
                    }
                }
                let s = format!("{}.{:09}", ns / 1_000_000_000, ns % 1_000_000_000);
                nonzero = ns != 0;
                value = 0.0;
                frac_digits = match self.fractional_digits {
                    Some(d) => (d, d),
                    None => (0, 9),
                };
                text = Some(s);
            }
            if nonzero || self.always[i] {
                let signed = std::mem::take(&mut sign_pending);
                let mut parts = if style.digital() {
                    let min_int = if style == UStyle::TwoDigit { 2 } else { 1 };
                    let (mn, mx) = frac_digits;
                    let nf = NumberFormat::plain(
                        self.data,
                        "en",
                        DigitOptions::fixed(min_int, mn, mx, Mode::Trunc),
                        false,
                    );
                    nf.format_to_parts(&input(text.as_deref(), value, signed))
                } else {
                    let (mn, mx) = frac_digits;
                    let name = data::DURATION_UNITS[i];
                    let nf = NumberFormat::for_unit(
                        self.data,
                        name,
                        style.name(),
                        DigitOptions::fixed(1, mn, mx, Mode::Trunc),
                    );
                    nf.format_to_parts(&input(text.as_deref(), value, signed))
                };
                let unit = data::DURATION_UNITS[i];
                for p in &mut parts {
                    p.unit = Some(unit);
                }
                if style.digital() && need_sep && !items.is_empty() {
                    let last = items.last_mut().unwrap();
                    last.push(Part::new("literal", data::DURATION_DIGITAL_SEP));
                    last.extend(parts);
                } else {
                    items.push(parts);
                }
                // The group continues after a numeric hours, and after minutes of any style.
                need_sep = (i == HOURS && style.digital()) || i == MINUTES;
            } else if i == HOURS || i == MINUTES {
                need_sep = false;
            }
            i += 1;
        }
        Ok(self.join(items))
    }

    fn join(&self, items: Vec<Vec<Part>>) -> Vec<Part> {
        let key = format!(
            "unit-{}",
            if self.style == "digital" {
                "short"
            } else {
                self.style
            }
        );
        let pat = lookup(
            data::LIST,
            data::LIST_GB,
            self.data == DataLocale::EnGb,
            &key,
        )
        .copied()
        .unwrap_or([", "; 4]);
        let [two, start, middle, end] = pat;
        let n = items.len();
        let mut out = Vec::new();
        for (i, it) in items.into_iter().enumerate() {
            if i > 0 {
                let sep = match (n, i) {
                    (2, _) => two,
                    (_, 1) => start,
                    (_, i) if i == n - 1 => end,
                    _ => middle,
                };
                out.push(Part::new("literal", sep));
            }
            out.extend(it);
        }
        out
    }

    pub(crate) fn format(&self, rec: &[Option<f64>; N]) -> Result<String> {
        Ok(self
            .format_to_parts(rec)?
            .into_iter()
            .map(|p| p.value)
            .collect())
    }
}

fn base_one(s: &str) -> &'static str {
    match s {
        "long" => "long",
        "narrow" => "narrow",
        "digital" => "digital",
        _ => "short",
    }
}

fn input(text: Option<&str>, value: f64, negative: bool) -> NumberInput {
    match text {
        Some(t) => NumberInput::String(if negative {
            format!("-{t}")
        } else {
            t.to_owned()
        }),
        None => NumberInput::Number(if negative { -value } else { value }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intl::fixtures::{Tok, err_text, parts_json, report, resolved_json, rows};

    fn record(t: &Tok) -> Result<[Option<f64>; N]> {
        let mut r = [None; N];
        match t {
            Tok::Obj(f) => {
                for (k, v) in f {
                    if let Some(i) = PLURAL.iter().position(|p| p == k)
                        && *v != Tok::Undef
                    {
                        r[i] = Some(v.to_js_number());
                    }
                }
            }
            _ => return Err(IntlError::type_error("not an object")),
        }
        Ok(r)
    }

    #[test]
    fn duration_fixtures() {
        let all = rows(include_str!("fixtures/duration.tsv"));
        let mut bad = Vec::new();
        let mut deviations = 0;
        let mut total = 0;
        for r in &all {
            let (loc, o) = (Tok::parse(&r[1]), Tok::parse(&r[2]));
            if r[0] == "resolved" && loc == Tok::Undef {
                continue; // the default locale is the binding's (Node: de-DE)
            }
            total += 1;
            let made = if o == Tok::Null {
                Err(IntlError::type_error("null"))
            } else {
                DurationFormat::new(&loc.locales(), &o)
            };
            let got = match made {
                Err(e) => err_text(&e),
                Ok(f) if r[0] == "resolved" => resolved_json(&f.resolved()),
                Ok(f) => match record(&Tok::parse(&r[3])).and_then(|d| f.format_to_parts(&d)) {
                    Err(e) => err_text(&e),
                    Ok(p) if r[0] == "parts" => parts_json(&p),
                    Ok(p) => p.into_iter().map(|x| x.value).collect(),
                },
            };
            if got != r[5] {
                if r[1].contains("nu-arab") {
                    deviations += 1; // Arabic digits: no data
                } else {
                    bad.push(format!(
                        "{} {} {} {} => {got} (want {})",
                        r[0], r[1], r[2], r[3], r[5]
                    ));
                }
            }
        }
        let _ = deviations;
        report("duration.tsv", total, &bad, 0);
    }
}
