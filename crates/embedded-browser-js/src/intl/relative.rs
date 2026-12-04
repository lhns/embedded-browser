//! `Intl.RelativeTimeFormat` for English: strings from `data::RELATIVE`, numbers through the
//! default `NumberFormat` digits.

use super::locale::{self, DataLocale};
use super::number::{DigitOptions, NumberFormat, NumberInput, lookup};
use super::{IntlError, OptionsSource, Part, ResolvedValue, Result, data, get_enum, get_string};

const UNITS: [&str; 8] = [
    "second", "minute", "hour", "day", "week", "month", "quarter", "year",
];

/// `Intl.RelativeTimeFormat`.
#[derive(Debug, Clone)]
pub(crate) struct RelativeTimeFormat {
    locale: String,
    data: DataLocale,
    style: &'static str,
    auto: bool,
    nf: NumberFormat,
}

impl RelativeTimeFormat {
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
        let style = get_enum(o, "style", &["long", "short", "narrow"])?.unwrap_or("long");
        let numeric = get_enum(o, "numeric", &["always", "auto"])?.unwrap_or("always");
        let kept: Vec<(&str, &str)> = res.keywords.iter().map(|(k, v)| (*k, v.as_str())).collect();
        Ok(RelativeTimeFormat {
            locale: res.locale_with(&kept),
            data: res.data,
            style,
            auto: numeric == "auto",
            nf: NumberFormat::plain(
                res.data,
                res.tag,
                DigitOptions::fixed(1, 0, 3, super::number::Mode::HalfExpand),
                true,
            ),
        })
    }

    /// `format(value, unit)` as parts; the number's parts carry `unit`. RangeError for a
    /// non-finite value or an unknown unit.
    pub(crate) fn format_to_parts(&self, value: f64, unit: &str) -> Result<Vec<Part>> {
        if !value.is_finite() {
            return Err(IntlError::range(
                "Value need to be finite number for Intl.RelativeTimeFormat.prototype.format()",
            ));
        }
        let singular = unit.strip_suffix('s').unwrap_or(unit);
        let Some(&unit_name) = UNITS.iter().find(|u| **u == singular) else {
            return Err(IntlError::range(format!(
                "Invalid unit argument for format() '{}'",
                super::clip(unit)
            )));
        };
        let key = format!("{unit_name}-{}", self.style);
        let row = lookup(
            data::RELATIVE,
            data::RELATIVE_GB,
            self.data == DataLocale::EnGb,
            &key,
        )
        .ok_or_else(|| IntlError::range("no relative-time data"))?;
        if self.auto {
            let word = if value == 0.0 {
                row[1]
            } else if value == -1.0 {
                row[0]
            } else if value == 1.0 {
                row[2]
            } else {
                ""
            };
            if !word.is_empty() {
                return Ok(vec![Part::new("literal", word)]);
            }
        }
        let past = value.is_sign_negative();
        let n = self.nf.format_to_parts(&NumberInput::Number(value.abs()));
        let one = n.iter().map(|p| p.value.as_str()).collect::<String>() == "1";
        let pat = row[if past { 5 } else { 3 } + usize::from(!one)];
        let (pre, post) = pat.split_once("{0}").unwrap_or((pat, ""));
        let mut out = Vec::new();
        if !pre.is_empty() {
            out.push(Part::new("literal", pre));
        }
        out.extend(n.into_iter().map(|mut p| {
            p.unit = Some(unit_static(unit_name));
            p
        }));
        if !post.is_empty() {
            out.push(Part::new("literal", post));
        }
        Ok(out)
    }

    pub(crate) fn format(&self, value: f64, unit: &str) -> Result<String> {
        Ok(self
            .format_to_parts(value, unit)?
            .into_iter()
            .map(|p| p.value)
            .collect())
    }

    pub(crate) fn resolved(&self) -> Vec<(&'static str, ResolvedValue)> {
        vec![
            ("locale", ResolvedValue::s(&self.locale)),
            ("style", ResolvedValue::s(self.style)),
            (
                "numeric",
                ResolvedValue::s(if self.auto { "auto" } else { "always" }),
            ),
            ("numberingSystem", ResolvedValue::s("latn")),
        ]
    }
}

fn unit_static(u: &str) -> &'static str {
    UNITS.iter().find(|x| **x == u).copied().unwrap_or("second")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intl::fixtures::{Tok, err_text, parts_json, report, resolved_json, rows};

    #[test]
    fn resolved_has_numbering_system() {
        let r = RelativeTimeFormat::new(&[], &Tok::Undef)
            .unwrap()
            .resolved();
        assert!(
            r.iter()
                .any(|(k, v)| *k == "numberingSystem" && *v == ResolvedValue::s("latn"))
        );
    }

    #[test]
    fn relative_fixtures() {
        let all = rows(include_str!("fixtures/relative.tsv"));
        let mut bad = Vec::new();
        let mut total = 0;
        let mut deviations = 0;
        for r in &all {
            let (loc, o) = (Tok::parse(&r[1]), Tok::parse(&r[2]));
            if r[0] == "resolved" && loc == Tok::Undef {
                continue; // the default locale is the binding's (Node: de-DE)
            }
            total += 1;
            // The unit column is a token, or a bare word in the generated blocks.
            let v = Tok::parse(&r[3]);
            let u = if r[4].starts_with('"') || r[4] == "undefined" {
                Tok::parse(&r[4])
            } else {
                Tok::Str(r[4].clone())
            };
            let made = if o == Tok::Null {
                Err(IntlError::type_error("null"))
            } else {
                RelativeTimeFormat::new(&loc.locales(), &o)
            };
            let got = match made {
                Err(e) => err_text(&e),
                Ok(f) if r[0] == "resolved" => resolved_json(&f.resolved()),
                Ok(f) => {
                    // ToNumber(value) (a BigInt throws), ToString(unit).
                    if matches!(v, Tok::Big(_)) {
                        "!TypeError".to_owned()
                    } else {
                        let res = f.format_to_parts(v.to_js_number(), &u.to_js_string());
                        match res {
                            Err(e) => err_text(&e),
                            Ok(p) if r[0] == "parts" => parts_json(&p),
                            Ok(p) => p.into_iter().map(|x| x.value).collect(),
                        }
                    }
                }
            };
            if got != r[5] && r[1].contains("nu-arab") {
                deviations += 1; // Arabic digits: no data
            } else if got != r[5] {
                bad.push(format!(
                    "{} {} {} {} {} => {got} (want {})",
                    r[0], r[1], r[2], r[3], r[4], r[5]
                ));
            }
        }
        assert_eq!(deviations, 2);
        report("relative.tsv", total, &bad, 0);
    }
}
