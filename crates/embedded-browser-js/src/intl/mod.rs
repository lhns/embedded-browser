//! The pure-Rust core of the native English `Intl` (ADR 0021, feature `js-intl`). No JS types
//! here: the bindings (`host/intl.rs`) read the options bag through [`OptionsSource`], call a
//! formatter and turn its [`Part`]s or [`ResolvedValue`]s back into JS values.
//!
//! API summary (all tables are `static` data in flash; formatters keep only their resolved
//! options):
//! - Shared (this file): [`IntlError`] (`Range` -> RangeError, `Type` -> TypeError), [`Result`],
//!   [`OptionsSource`] (read a property as string / bool / number, `None` for undefined; the
//!   binding implements it over the JS object and must be called in spec order),
//!   [`Part`] (`kind`, `value`, `source`), [`ResolvedValue`], and the spec's option readers
//!   [`get_enum`] (GetOption with allowed values), [`get_string`], [`get_bool`],
//!   [`get_number`] (GetNumberOption: range, floor, RangeError) and [`default_number`].
//! - `tz`: the zone table `tz.bin` (`Zone`, `TimeZone`, [`tz::lookup`], [`tz::TimeZone::parse`],
//!   [`tz::offset_at`], [`tz::names`], [`tz::primary_names_sorted`], [`tz::country_zones`]).
//! - `locale`: BCP 47 parsing and canonicalization (`canonicalize`, `canonicalize_list`),
//!   negotiation (`resolve` -> `Resolved`, data = `en` or `en-GB`), and the `Locale` object's
//!   logic (`Locale::new(tag, options)`, accessors, `maximize`, `minimize`, `get_*`).
//! - `date`: DateTimeFormat (`DateTimeFormat::new(locales, options, default_zone)`, `format`,
//!   `format_to_parts`, `format_range`, `format_range_to_parts`, `resolved`), the
//!   `toLocale*String` entry (`DateTimeFormat::for_to_locale(kind, ..)`), and the civil-date
//!   helpers (`days_from_civil`, `civil_from_days`, `time_clip`).
//! - `data`: generated English tables (`tools/intl/gen_cldr.mjs`; CLDR via Node's ICU).
//! - Fixtures (`fixtures/*.tsv`, tests only): `tools/intl/gen_fixtures.mjs`, line format in
//!   `tools/intl/fixture_io.mjs`; [`fixtures`] below parses them.
pub(crate) mod collation_data;
pub(crate) mod collator;
pub(crate) mod data;
pub(crate) mod date;
pub(crate) mod display;
pub(crate) mod duration;
#[cfg(test)]
mod limits_tests;
pub(crate) mod list;
pub(crate) mod locale;
pub(crate) mod number;
pub(crate) mod plural;
pub(crate) mod relative;
pub(crate) mod tz;

use std::fmt;

/// A spec error: the binding throws a `RangeError` or `TypeError` with the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum IntlError {
    Range(String),
    Type(String),
}

impl IntlError {
    pub(crate) fn range(msg: impl Into<String>) -> Self {
        Self::Range(msg.into())
    }

    pub(crate) fn type_error(msg: impl Into<String>) -> Self {
        Self::Type(msg.into())
    }
}

impl fmt::Display for IntlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Range(m) | Self::Type(m) => f.write_str(m),
        }
    }
}

pub(crate) type Result<T> = core::result::Result<T, IntlError>;

/// `s` for an error message: at most 64 characters, so that hostile input is not copied into
/// every error it causes.
pub(crate) fn clip(s: &str) -> std::borrow::Cow<'_, str> {
    match s.char_indices().nth(64) {
        Some((i, _)) => format!("{}...", &s[..i]).into(),
        None => s.into(),
    }
}

/// The options bag, as the binding reads it. Each call is one `Get(options, name)` followed by
/// the conversion; `Ok(None)` is `undefined`. The `Err` is an exception thrown by a getter or
/// conversion (already the right error), so the formatter must call these in spec order.
pub(crate) trait OptionsSource {
    /// `ToString(value)`.
    fn get_string(&self, name: &str) -> Result<Option<String>>;
    /// `ToBoolean(value)`.
    fn get_bool(&self, name: &str) -> Result<Option<bool>>;
    /// `ToNumber(value)` (may be NaN).
    fn get_number(&self, name: &str) -> Result<Option<f64>>;
    /// For `useGrouping` (GetBooleanOrStringNumberFormatOption): `None` for undefined,
    /// `Bool(true)` only for the boolean `true`, `Bool(false)` for any other falsy value
    /// (`false`, `0`, `""`, `null`, NaN), else `Str(ToString(value))`. The default reads the
    /// property as a string only; the binding overrides it with the `typeof` test.
    fn get_bool_or_string(&self, name: &str) -> Result<Option<BoolOrStr>> {
        Ok(self.get_string(name)?.map(BoolOrStr::Str))
    }
}

/// See [`OptionsSource::get_bool_or_string`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BoolOrStr {
    Bool(bool),
    Str(String),
}

/// `Intl.supportedValuesOf(key)`: the values this engine supports, sorted; RangeError for an
/// unknown key.
pub(crate) fn supported_values_of(key: &str) -> Result<Vec<String>> {
    let own = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    Ok(match key {
        "calendar" => own(&["gregory"]),
        "collation" => own(&["emoji", "eor"]),
        "currency" => data::CURRENCIES.iter().map(|c| c.0.to_owned()).collect(),
        "numberingSystem" => own(&["latn"]),
        "timeZone" => tz::primary_names_sorted()
            .into_iter()
            .map(str::to_owned)
            .collect(),
        "unit" => own(data::UNIT_NAMES),
        _ => return Err(IntlError::range(format!("Invalid key : {key}"))),
    })
}

/// One element of `formatToParts` / `formatRangeToParts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Part {
    pub kind: &'static str,
    pub value: String,
    /// `startRange`, `endRange` or `shared` (range formats only).
    pub source: Option<&'static str>,
    /// The `unit` property of `RelativeTimeFormat.formatToParts` number parts (`day`, ...).
    pub unit: Option<&'static str>,
}

impl Part {
    pub(crate) fn new(kind: &'static str, value: impl Into<String>) -> Self {
        Self {
            kind,
            value: value.into(),
            source: None,
            unit: None,
        }
    }
}

/// A `resolvedOptions()` value.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ResolvedValue {
    Str(String),
    Bool(bool),
    Int(i64),
    Strs(Vec<&'static str>),
}

impl ResolvedValue {
    pub(crate) fn s(v: &str) -> Self {
        Self::Str(v.to_owned())
    }
}

/// ECMA-402 GetOption for a string: `Ok(None)` when undefined; RangeError when `allowed` is not
/// empty and the value is not in it. The returned string is the allowed table's own.
pub(crate) fn get_enum(
    o: &dyn OptionsSource,
    name: &str,
    allowed: &[&'static str],
) -> Result<Option<&'static str>> {
    let Some(v) = o.get_string(name)? else {
        return Ok(None);
    };
    match allowed.iter().find(|a| **a == v) {
        Some(a) => Ok(Some(a)),
        None => Err(IntlError::range(format!(
            "Value {v} out of range for Intl options property {name}"
        ))),
    }
}

/// GetOption with a free-form string value.
pub(crate) fn get_string(o: &dyn OptionsSource, name: &str) -> Result<Option<String>> {
    o.get_string(name)
}

/// GetOption for a boolean.
pub(crate) fn get_bool(o: &dyn OptionsSource, name: &str) -> Result<Option<bool>> {
    o.get_bool(name)
}

/// DefaultNumberOption: NaN or outside `min..=max` is a RangeError; the value is floored.
pub(crate) fn default_number(
    v: Option<f64>,
    name: &str,
    min: f64,
    max: f64,
    fallback: Option<f64>,
) -> Result<Option<f64>> {
    let Some(v) = v else {
        return Ok(fallback);
    };
    if v.is_nan() || v < min || v > max {
        return Err(IntlError::range(format!("{name} value is out of range.")));
    }
    Ok(Some(v.floor()))
}

/// GetNumberOption.
pub(crate) fn get_number(
    o: &dyn OptionsSource,
    name: &str,
    min: f64,
    max: f64,
    fallback: Option<f64>,
) -> Result<Option<f64>> {
    default_number(o.get_number(name)?, name, min, max, fallback)
}

/// Fixture files of the tests (format: `tools/intl/fixture_io.mjs`).
#[cfg(test)]
pub(crate) mod fixtures {
    /// The records of a fixture file: tab-separated fields, `\\ \t \n \r` unescaped; blank and
    /// `#` lines skipped.
    pub(crate) fn rows(text: &str) -> Vec<Vec<String>> {
        text.lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(|l| l.split('\t').map(unescape).collect())
            .collect()
    }

    fn unescape(f: &str) -> String {
        let mut out = String::with_capacity(f.len());
        let mut it = f.chars();
        while let Some(c) = it.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match it.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some(o) => out.push(o),
                None => out.push('\\'),
            }
        }
        out
    }

    /// A fixture value token (`tools/intl/fixtures_misc.mjs` header): JSON plus `undefined`,
    /// `NaN`, `Infinity`, `-0` and BigInt literals (`123n`). As an options bag it is an
    /// [`OptionsSource`](super::OptionsSource) with JS conversions.
    #[derive(Debug, Clone, PartialEq)]
    pub(crate) enum Tok {
        Undef,
        Null,
        Bool(bool),
        Num(f64),
        Str(String),
        Big(String),
        Arr(Vec<Tok>),
        Obj(Vec<(String, Tok)>),
    }

    impl Tok {
        pub(crate) fn parse(s: &str) -> Tok {
            if s.trim().is_empty() {
                return Tok::Undef;
            }
            let chars: Vec<char> = s.chars().collect();
            let mut i = 0;
            let t = Self::value(&chars, &mut i);
            assert!(i == chars.len(), "trailing token text in {s:?}");
            t
        }

        fn skip(c: &[char], i: &mut usize) {
            while *i < c.len() && c[*i].is_whitespace() {
                *i += 1;
            }
        }

        fn value(c: &[char], i: &mut usize) -> Tok {
            Self::skip(c, i);
            match c[*i] {
                '"' => Tok::Str(Self::string(c, i)),
                '[' => {
                    *i += 1;
                    let mut v = Vec::new();
                    loop {
                        Self::skip(c, i);
                        if c[*i] == ']' {
                            *i += 1;
                            return Tok::Arr(v);
                        }
                        v.push(Self::value(c, i));
                        Self::skip(c, i);
                        if c[*i] == ',' {
                            *i += 1;
                        }
                    }
                }
                '{' => {
                    *i += 1;
                    let mut v = Vec::new();
                    loop {
                        Self::skip(c, i);
                        if c[*i] == '}' {
                            *i += 1;
                            return Tok::Obj(v);
                        }
                        let k = Self::string(c, i);
                        Self::skip(c, i);
                        assert_eq!(c[*i], ':');
                        *i += 1;
                        v.push((k, Self::value(c, i)));
                        Self::skip(c, i);
                        if c[*i] == ',' {
                            *i += 1;
                        }
                    }
                }
                _ => {
                    let st = *i;
                    while *i < c.len() && !matches!(c[*i], ',' | ']' | '}') {
                        *i += 1;
                    }
                    let w: String = c[st..*i].iter().collect();
                    let w = w.trim();
                    match w {
                        "undefined" => Tok::Undef,
                        "null" => Tok::Null,
                        "true" => Tok::Bool(true),
                        "false" => Tok::Bool(false),
                        "NaN" => Tok::Num(f64::NAN),
                        "Infinity" => Tok::Num(f64::INFINITY),
                        "-Infinity" => Tok::Num(f64::NEG_INFINITY),
                        "-0" => Tok::Num(-0.0),
                        _ => match w.strip_suffix('n') {
                            Some(d) => Tok::Big(d.to_owned()),
                            None => Tok::Num(w.parse().unwrap_or_else(|_| panic!("token {w:?}"))),
                        },
                    }
                }
            }
        }

        fn string(c: &[char], i: &mut usize) -> String {
            assert_eq!(c[*i], '"');
            *i += 1;
            let mut out = String::new();
            let mut units: Vec<u16> = Vec::new();
            let flush = |units: &mut Vec<u16>, out: &mut String| {
                out.push_str(&String::from_utf16_lossy(units));
                units.clear();
            };
            loop {
                let ch = c[*i];
                *i += 1;
                match ch {
                    '"' => {
                        flush(&mut units, &mut out);
                        return out;
                    }
                    '\\' => {
                        let e = c[*i];
                        *i += 1;
                        if e == 'u' {
                            let h: String = c[*i..*i + 4].iter().collect();
                            *i += 4;
                            units.push(u16::from_str_radix(&h, 16).unwrap());
                            continue;
                        }
                        flush(&mut units, &mut out);
                        out.push(match e {
                            'n' => '\n',
                            't' => '\t',
                            'r' => '\r',
                            'b' => '\u{8}',
                            'f' => '\u{c}',
                            o => o,
                        });
                    }
                    o => {
                        flush(&mut units, &mut out);
                        out.push(o);
                    }
                }
            }
        }

        /// ECMAScript ToString for the scalar tokens.
        pub(crate) fn to_js_string(&self) -> String {
            match self {
                Tok::Undef => "undefined".into(),
                Tok::Null => "null".into(),
                Tok::Bool(b) => b.to_string(),
                Tok::Num(n) if n.is_nan() => "NaN".into(),
                Tok::Num(n) if n.is_infinite() => {
                    if *n > 0.0 { "Infinity" } else { "-Infinity" }.into()
                }
                Tok::Num(n) => format!("{n}"),
                Tok::Str(s) | Tok::Big(s) => s.clone(),
                Tok::Arr(v) => v
                    .iter()
                    .map(Tok::to_js_string)
                    .collect::<Vec<_>>()
                    .join(","),
                Tok::Obj(_) => "[object Object]".into(),
            }
        }

        pub(crate) fn to_js_number(&self) -> f64 {
            match self {
                Tok::Undef => f64::NAN,
                Tok::Null => 0.0,
                Tok::Bool(b) => f64::from(u8::from(*b)),
                Tok::Num(n) => *n,
                Tok::Str(s) => {
                    let t = s.trim();
                    if t.is_empty() {
                        0.0
                    } else {
                        t.parse().unwrap_or(f64::NAN)
                    }
                }
                _ => f64::NAN,
            }
        }

        pub(crate) fn to_js_bool(&self) -> bool {
            match self {
                Tok::Undef | Tok::Null => false,
                Tok::Bool(b) => *b,
                Tok::Num(n) => *n != 0.0 && !n.is_nan(),
                Tok::Str(s) => !s.is_empty(),
                _ => true,
            }
        }

        fn prop(&self, name: &str) -> Option<&Tok> {
            match self {
                Tok::Obj(v) => v
                    .iter()
                    .find(|(k, _)| k == name)
                    .map(|(_, t)| t)
                    .filter(|t| **t != Tok::Undef),
                _ => None,
            }
        }

        /// The locale list argument: a string, an array of strings, or `undefined`.
        pub(crate) fn locales(&self) -> Vec<String> {
            match self {
                Tok::Str(s) => vec![s.clone()],
                Tok::Arr(v) => v.iter().map(Tok::to_js_string).collect(),
                _ => Vec::new(),
            }
        }
    }

    impl super::OptionsSource for Tok {
        fn get_string(&self, name: &str) -> super::Result<Option<String>> {
            Ok(self.prop(name).map(Tok::to_js_string))
        }
        fn get_bool(&self, name: &str) -> super::Result<Option<bool>> {
            Ok(self.prop(name).map(Tok::to_js_bool))
        }
        fn get_number(&self, name: &str) -> super::Result<Option<f64>> {
            Ok(self.prop(name).map(Tok::to_js_number))
        }
        fn get_bool_or_string(&self, name: &str) -> super::Result<Option<super::BoolOrStr>> {
            Ok(self.prop(name).map(|t| match t {
                Tok::Bool(true) => super::BoolOrStr::Bool(true),
                t if !t.to_js_bool() => super::BoolOrStr::Bool(false),
                t => super::BoolOrStr::Str(t.to_js_string()),
            }))
        }
    }

    /// `JSON.stringify` of a string.
    pub(crate) fn json_str(s: &str) -> String {
        let mut o = String::from("\"");
        for c in s.chars() {
            match c {
                '"' => o.push_str("\\\""),
                '\\' => o.push_str("\\\\"),
                '\n' => o.push_str("\\n"),
                '\r' => o.push_str("\\r"),
                '\t' => o.push_str("\\t"),
                '\u{8}' => o.push_str("\\b"),
                '\u{c}' => o.push_str("\\f"),
                c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
                c => o.push(c),
            }
        }
        o.push('"');
        o
    }

    /// The fixtures' `parts` text.
    pub(crate) fn parts_json(parts: &[super::Part]) -> String {
        let items: Vec<String> = parts
            .iter()
            .map(|p| {
                let mut s = format!(
                    "{{\"type\":{},\"value\":{}",
                    json_str(p.kind),
                    json_str(&p.value)
                );
                if let Some(u) = p.unit {
                    s.push_str(&format!(",\"unit\":{}", json_str(u)));
                }
                if let Some(u) = p.source {
                    s.push_str(&format!(",\"source\":{}", json_str(u)));
                }
                s.push('}');
                s
            })
            .collect();
        format!("[{}]", items.join(","))
    }

    /// The fixtures' `resolved` text.
    pub(crate) fn resolved_json(r: &[(&'static str, super::ResolvedValue)]) -> String {
        use super::ResolvedValue as V;
        let items: Vec<String> = r
            .iter()
            .map(|(k, v)| {
                let v = match v {
                    V::Str(s) => json_str(s),
                    V::Bool(b) => b.to_string(),
                    V::Int(i) => i.to_string(),
                    V::Strs(a) => format!(
                        "[{}]",
                        a.iter().map(|s| json_str(s)).collect::<Vec<_>>().join(",")
                    ),
                };
                format!("{}:{v}", json_str(k))
            })
            .collect();
        format!("{{{}}}", items.join(","))
    }

    /// `!RangeError` / `!TypeError`.
    pub(crate) fn err_text(e: &super::IntlError) -> String {
        match e {
            super::IntlError::Range(_) => "!RangeError".into(),
            super::IntlError::Type(_) => "!TypeError".into(),
        }
    }

    /// Reports a fixture comparison: every mismatch beyond the `tolerated` documented
    /// deviations fails the test.
    pub(crate) fn report(name: &str, total: usize, bad: &[String], tolerated: usize) {
        eprintln!(
            "{name}: {}/{} match ({} documented deviations)",
            total - bad.len(),
            total,
            bad.len()
        );
        assert!(
            bad.len() <= tolerated,
            "{} mismatches of {total} (tolerated {tolerated}):\n{}",
            bad.len(),
            bad.iter().take(80).cloned().collect::<Vec<_>>().join("\n")
        );
    }

    /// An options bag written `k=v;k=v` (values never contain `;` or `=`): a test
    /// [`OptionsSource`](super::OptionsSource). `true`/`false` are booleans for `get_bool`.
    pub(crate) struct Kv(pub Vec<(String, String)>);

    impl Kv {
        pub(crate) fn parse(s: &str) -> Self {
            Self(
                s.split(';')
                    .filter(|p| !p.is_empty())
                    .map(|p| {
                        let (k, v) = p.split_once('=').unwrap_or((p, ""));
                        (k.to_owned(), v.to_owned())
                    })
                    .collect(),
            )
        }

        fn find(&self, name: &str) -> Option<&str> {
            self.0
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        }
    }

    impl super::OptionsSource for Kv {
        fn get_string(&self, name: &str) -> super::Result<Option<String>> {
            Ok(self.find(name).map(str::to_owned))
        }
        fn get_bool(&self, name: &str) -> super::Result<Option<bool>> {
            Ok(self
                .find(name)
                .map(|v| !(v.is_empty() || v == "false" || v == "0")))
        }
        fn get_number(&self, name: &str) -> super::Result<Option<f64>> {
            Ok(self.find(name).map(|v| v.parse().unwrap_or(f64::NAN)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::Kv;
    use super::*;

    #[test]
    fn supported_values() {
        for k in [
            "calendar",
            "collation",
            "currency",
            "numberingSystem",
            "timeZone",
            "unit",
        ] {
            let v = supported_values_of(k).unwrap();
            assert!(!v.is_empty() && v.windows(2).all(|w| w[0] < w[1]), "{k}");
        }
        assert!(supported_values_of("bogus").is_err());
        assert!(
            supported_values_of("timeZone")
                .unwrap()
                .iter()
                .any(|z| z == "Europe/Berlin")
        );
    }

    #[test]
    fn enum_option_validates() {
        let o = Kv::parse("a=long;b=bogus");
        assert_eq!(get_enum(&o, "a", &["short", "long"]).unwrap(), Some("long"));
        assert_eq!(get_enum(&o, "z", &["short"]).unwrap(), None);
        assert!(matches!(
            get_enum(&o, "b", &["short"]),
            Err(IntlError::Range(_))
        ));
    }

    #[test]
    fn number_option_floors_and_checks() {
        let o = Kv::parse("a=2.7;b=9;c=x");
        assert_eq!(get_number(&o, "a", 1.0, 3.0, None).unwrap(), Some(2.0));
        assert_eq!(get_number(&o, "z", 1.0, 3.0, Some(5.0)).unwrap(), Some(5.0));
        assert!(get_number(&o, "b", 1.0, 3.0, None).is_err());
        assert!(get_number(&o, "c", 1.0, 3.0, None).is_err());
    }
}
