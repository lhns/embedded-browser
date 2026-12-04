//! `Intl.PluralRules` for English (CLDR plural rules of `en`).

use super::number::{DigitOptions, Rounded, Value};
use super::{IntlError, OptionsSource, ResolvedValue, Result, get_enum, locale};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Cardinal,
    Ordinal,
}

/// `Intl.PluralRules`.
#[derive(Debug, Clone)]
pub(crate) struct PluralRules {
    kind: Kind,
    digits: DigitOptions,
}

impl PluralRules {
    pub(crate) fn new(locales: &[String], o: &dyn OptionsSource) -> Result<Self> {
        locale::canonicalize_list(locales)?;
        get_enum(o, "localeMatcher", &["lookup", "best fit"])?;
        let kind = match get_enum(o, "type", &["cardinal", "ordinal"])? {
            Some("ordinal") => Kind::Ordinal,
            _ => Kind::Cardinal,
        };
        let digits = DigitOptions::read(o, 0, 3, false)?;
        Ok(PluralRules { kind, digits })
    }

    fn category(&self, r: &Rounded) -> &'static str {
        match self.kind {
            Kind::Cardinal => {
                if r.is_one {
                    "one"
                } else {
                    "other"
                }
            }
            Kind::Ordinal => {
                // n % 10 and n % 100 of a number with an integer value.
                if r.frac.bytes().any(|b| b != b'0') {
                    return "other";
                }
                let b = r.int.as_bytes();
                let d = |i: usize| b.len().checked_sub(i).map_or(0, |p| b[p] - b'0');
                let (n10, n100) = (d(1), d(2) * 10 + d(1));
                match (n10, n100) {
                    (1, n) if n != 11 => "one",
                    (2, n) if n != 12 => "two",
                    (3, n) if n != 13 => "few",
                    _ => "other",
                }
            }
        }
    }

    /// `select(n)` for the converted number (`ToNumber`; a BigInt is the binding's TypeError).
    pub(crate) fn select(&self, n: f64) -> &'static str {
        match Value::from_f64(n) {
            Value::Fin(d) => self.category(&self.digits.format(&d)),
            _ => "other",
        }
    }

    /// `selectRange(start, end)`: RangeError for NaN. English: only `other` to `one` gives
    /// `one` (CLDR `pluralRanges`; ICU answers `other` for the pairs the table lacks).
    pub(crate) fn select_range(&self, x: f64, y: f64) -> Result<&'static str> {
        if x.is_nan() || y.is_nan() {
            return Err(IntlError::range("Invalid number value"));
        }
        let (a, b) = (self.select(x), self.select(y));
        Ok(if a == "other" && b == "one" {
            "one"
        } else {
            "other"
        })
    }

    pub(crate) fn resolved(&self) -> Vec<(&'static str, ResolvedValue)> {
        let mut v = vec![
            ("locale", ResolvedValue::s("en")),
            (
                "type",
                ResolvedValue::s(match self.kind {
                    Kind::Cardinal => "cardinal",
                    Kind::Ordinal => "ordinal",
                }),
            ),
        ];
        v.extend(self.digits.resolved());
        v.push((
            "pluralCategories",
            ResolvedValue::Strs(match self.kind {
                Kind::Cardinal => vec!["one", "other"],
                Kind::Ordinal => vec!["one", "two", "few", "other"],
            }),
        ));
        v.extend(self.digits.resolved_tail());
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intl::fixtures::{Tok, err_text, report, resolved_json, rows};

    fn make(loc: &Tok, o: &Tok) -> Result<PluralRules> {
        if *o == Tok::Null {
            return Err(IntlError::type_error("null"));
        }
        PluralRules::new(&loc.locales(), o)
    }

    /// `ToNumber`; a BigInt throws.
    fn num(t: &Tok) -> Result<f64> {
        if matches!(t, Tok::Big(_)) {
            return Err(IntlError::type_error("BigInt"));
        }
        Ok(t.to_js_number())
    }

    #[test]
    fn spec_hard_requirements() {
        let o = Tok::parse(r#"{"minimumFractionDigits":2}"#);
        assert_eq!(make(&Tok::Undef, &o).unwrap().select(1.0), "other");
        assert_eq!(make(&Tok::Undef, &Tok::Undef).unwrap().select(1.0), "one");
    }

    #[test]
    fn plural_fixtures() {
        let all = rows(include_str!("fixtures/plural.tsv"));
        let mut bad = Vec::new();
        let mut total = 0;
        for r in &all {
            let (loc, o) = (Tok::parse(&r[1]), Tok::parse(&r[2]));
            if r[0] == "resolved" && loc == Tok::Undef {
                continue; // the default locale is the binding's (Node: de-DE)
            }
            total += 1;
            let (x, y) = (Tok::parse(&r[3]), Tok::parse(&r[4]));
            let got = match make(&loc, &o) {
                Err(e) => err_text(&e),
                Ok(p) => match r[0].as_str() {
                    "select" => num(&x).map_or_else(|e| err_text(&e), |n| p.select(n).to_owned()),
                    "resolved" => resolved_json(&p.resolved()),
                    _ => num(&x)
                        .and_then(|a| num(&y).map(|b| (a, b)))
                        .and_then(|(a, b)| p.select_range(a, b))
                        .map_or_else(|e| err_text(&e), str::to_owned),
                },
            };
            if got != r[5] {
                bad.push(format!(
                    "{} {} {} {} {} => {got} (want {})",
                    r[0], r[1], r[2], r[3], r[4], r[5]
                ));
            }
        }
        report("plural.tsv", total, &bad, 0);
    }
}
