//! The pure-Rust core of the native English `Intl` (ADR 0021, feature `js-intl`). No JS types
//! here: the bindings (`host/intl.rs`) read the options bag through [`OptionsSource`], call a
//! formatter and turn its [`Part`]s or [`ResolvedValue`]s back into JS values.
//!
//! API summary (all tables are `static` data in flash; formatters keep only their resolved
//! options):
//! - Shared (this file): [`IntlError`] (`Range` -> RangeError, `Type` -> TypeError), [`Result`],
//!   [`OptionsSource`] (read a property as string / bool / number, `None` for undefined; the
//!   binding implements it over the JS object and must be called in spec order), [`NoOptions`],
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
// bindings: host/intl.rs (the bindings remove this when they use the core)
#![allow(dead_code)]

pub(crate) mod data;
pub(crate) mod date;
pub(crate) mod locale;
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
}

/// `undefined` options.
pub(crate) struct NoOptions;

impl OptionsSource for NoOptions {
    fn get_string(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn get_bool(&self, _: &str) -> Result<Option<bool>> {
        Ok(None)
    }
    fn get_number(&self, _: &str) -> Result<Option<f64>> {
        Ok(None)
    }
}

/// One element of `formatToParts` / `formatRangeToParts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Part {
    pub kind: &'static str,
    pub value: String,
    /// `startRange`, `endRange` or `shared` (range formats only).
    pub source: Option<&'static str>,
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
