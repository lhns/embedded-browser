//! `Intl.ListFormat` for English: patterns per type and style from `data::LIST` (en-GB drops
//! the Oxford comma).

use super::locale::{self, DataLocale};
use super::number::lookup;
use super::{OptionsSource, Part, ResolvedValue, Result, data, get_enum};

/// `Intl.ListFormat`.
#[derive(Debug, Clone)]
pub(crate) struct ListFormat {
    locale: String,
    data: DataLocale,
    kind: &'static str,
    style: &'static str,
}

impl ListFormat {
    pub(crate) fn new(locales: &[String], o: &dyn OptionsSource) -> Result<Self> {
        let locales = locale::canonicalize_list(locales)?;
        let res = locale::resolve(&locales, &[]);
        get_enum(o, "localeMatcher", &["lookup", "best fit"])?;
        let kind =
            get_enum(o, "type", &["conjunction", "disjunction", "unit"])?.unwrap_or("conjunction");
        let style = get_enum(o, "style", &["long", "short", "narrow"])?.unwrap_or("long");
        Ok(ListFormat {
            locale: res.tag.to_owned(),
            data: res.data,
            kind,
            style,
        })
    }

    /// The items of `next` (`Ok(None)` ends them; an error aborts) as `element` and `literal`
    /// pieces handed to `emit`, with two items of lookahead and no copy of the list.
    fn walk<S: AsRef<str>, E>(
        &self,
        mut next: impl FnMut() -> core::result::Result<Option<S>, E>,
        mut emit: impl FnMut(&'static str, &str),
    ) -> core::result::Result<(), E> {
        let key = format!("{}-{}", self.kind, self.style);
        let pat = lookup(
            data::LIST,
            data::LIST_GB,
            self.data == DataLocale::EnGb,
            &key,
        )
        .copied()
        .unwrap_or([", "; 4]);
        let [two, start, middle, end] = pat;
        let Some(mut cur) = next()? else {
            return Ok(());
        };
        let mut ahead = next()?;
        let mut i = 0;
        loop {
            if !cur.as_ref().is_empty() {
                emit("element", cur.as_ref());
            }
            let Some(following) = ahead.take() else {
                return Ok(());
            };
            let after = next()?;
            emit(
                "literal",
                match (i, after.is_none()) {
                    (0, true) => two,
                    (0, false) => start,
                    (_, true) => end,
                    _ => middle,
                },
            );
            cur = following;
            ahead = after;
            i += 1;
        }
    }

    /// `formatToParts` over items that can fail to arrive (the binding's iterator).
    pub(crate) fn format_to_parts_with<S: AsRef<str>, E>(
        &self,
        next: impl FnMut() -> core::result::Result<Option<S>, E>,
    ) -> core::result::Result<Vec<Part>, E> {
        let mut out = Vec::new();
        self.walk(next, |kind, text| out.push(Part::new(kind, text)))?;
        Ok(out)
    }

    /// `format` over items that can fail to arrive: the text only, no parts.
    pub(crate) fn format_with<S: AsRef<str>, E>(
        &self,
        next: impl FnMut() -> core::result::Result<Option<S>, E>,
    ) -> core::result::Result<String, E> {
        let mut out = String::new();
        self.walk(next, |_, text| out.push_str(text))?;
        Ok(out)
    }

    /// `formatToParts`: `element` and `literal` parts. Every item is a string (the binding
    /// throws a TypeError otherwise).
    pub(crate) fn format_to_parts<S: AsRef<str>>(&self, items: &[S]) -> Vec<Part> {
        let mut it = items.iter();
        match self.format_to_parts_with(|| Ok::<_, std::convert::Infallible>(it.next())) {
            Ok(p) => p,
            Err(e) => match e {},
        }
    }

    pub(crate) fn format<S: AsRef<str>>(&self, items: &[S]) -> String {
        let mut it = items.iter();
        match self.format_with(|| Ok::<_, std::convert::Infallible>(it.next())) {
            Ok(p) => p,
            Err(e) => match e {},
        }
    }

    pub(crate) fn resolved(&self) -> Vec<(&'static str, ResolvedValue)> {
        vec![
            ("locale", ResolvedValue::s(&self.locale)),
            ("type", ResolvedValue::s(self.kind)),
            ("style", ResolvedValue::s(self.style)),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intl::IntlError;
    use crate::intl::fixtures::{Tok, err_text, parts_json, report, resolved_json, rows};

    #[test]
    fn list_fixtures() {
        let all = rows(include_str!("fixtures/list.tsv"));
        let mut bad = Vec::new();
        let mut total = 0;
        for r in &all {
            let (loc, o) = (Tok::parse(&r[1]), Tok::parse(&r[2]));
            if r[0] == "resolved" && loc == Tok::Undef {
                continue; // the default locale is the binding's (Node: de-DE)
            }
            total += 1;
            let items = Tok::parse(&r[3]);
            let made = if o == Tok::Null {
                Err(IntlError::type_error("null"))
            } else {
                ListFormat::new(&loc.locales(), &o)
            };
            let got = match made {
                Err(e) => err_text(&e),
                Ok(l) if r[0] == "resolved" => resolved_json(&l.resolved()),
                Ok(l) => match &items {
                    Tok::Arr(v) if v.iter().all(|t| matches!(t, Tok::Str(_))) => {
                        let s: Vec<String> = v.iter().map(Tok::to_js_string).collect();
                        if r[0] == "format" {
                            l.format(&s)
                        } else {
                            parts_json(&l.format_to_parts(&s))
                        }
                    }
                    Tok::Undef => String::new(),
                    _ => "!TypeError".to_owned(),
                },
            };
            if got != r[5] {
                bad.push(format!(
                    "{} {} {} {} => {got} (want {})",
                    r[0], r[1], r[2], r[3], r[5]
                ));
            }
        }
        report("list.tsv", total, &bad, 0);
    }
}
