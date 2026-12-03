//! `Intl.DisplayNames` for English: names from the generated tables in `data` (regions,
//! scripts, languages and dialects, currencies, calendars, date-time fields) following ICU's
//! `LocaleDisplayNames` for composite language tags.

use super::locale::{self, DataLocale, LangTag};
use super::{IntlError, OptionsSource, ResolvedValue, Result, data, get_enum};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Type {
    Language,
    Region,
    Script,
    Currency,
    Calendar,
    DateTimeField,
}

const TYPES: [&str; 6] = [
    "language",
    "region",
    "script",
    "currency",
    "calendar",
    "dateTimeField",
];

/// Names of the variant subtags CLDR English names (the others display upper-cased, as in
/// Node). Taken from Node's ICU 78 / CLDR 48.
static VARIANTS: &[(&str, &str)] = &[
    ("1606nict", "Late Middle French to 1606"),
    ("1694acad", "Early Modern French"),
    ("1901", "Traditional German orthography"),
    ("1959acad", "Academic"),
    ("1994", "Standardized Resian orthography"),
    ("1996", "German orthography of 1996"),
    ("abl1943", "Orthographic formulation of 1943"),
    ("alalc97", "ALA-LC Romanization, 1997 edition"),
    ("aluku", "Aluku dialect"),
    (
        "ao1990",
        "Portuguese Language Orthographic Agreement of 1990",
    ),
    ("baku1926", "Baku"),
    ("balanka", "Balanka dialect of Anii"),
    ("barla", "Barlavento dialect group of Kabuverdianu"),
    ("biske", "San Giorgio/Bila dialect"),
    ("bohoric", "Bohorič alphabet"),
    ("boont", "Boontling"),
    ("dajnko", "Dajnko alphabet"),
    ("ekavsk", "Serbian with Ekavian pronunciation"),
    ("emodeng", "Early Modern English"),
    ("fonipa", "IPA Phonetics"),
    ("fonupa", "UPA Phonetics"),
    ("hepburn", "Hepburn romanization"),
    ("heploc", "ALA-LC Romanization, 1997 edition"),
    ("ijekavsk", "Serbian with Ijekavian pronunciation"),
    ("kkcor", "Common Orthography"),
    ("kscor", "Standard Orthography"),
    ("lipaw", "The Lipovaz dialect of Resian"),
    ("luna1918", "Luna"),
    ("metelko", "Metelko alphabet"),
    ("monoton", "Monotonic"),
    ("ndyuka", "Ndyuka dialect"),
    ("nedis", "Natisone dialect"),
    ("njiva", "Gniva/Njiva dialect"),
    ("nulik", "Modern Volapük"),
    ("osojs", "Oseacco/Osojane dialect"),
    ("oxendict", "Oxford English Dictionary spelling"),
    ("pamaka", "Pamaka dialect"),
    ("petr1708", "Petr"),
    ("pinyin", "Pinyin romanization"),
    ("polyton", "Polytonic"),
    ("posix", "Computer"),
    ("rigik", "Classic Volapük"),
    ("rozaj", "Resian"),
    ("scotland", "Scottish Standard English"),
    ("scouse", "Scouse"),
    ("solba", "Stolvizza/Solbica dialect"),
    ("sotav", "Sotavento dialect group of Kabuverdianu"),
    ("tarask", "Taraskievica orthography"),
    ("uccor", "Unified Orthography"),
    ("ucrcor", "Unified Revised Orthography"),
    ("unifon", "Unifon phonetic alphabet"),
    ("valencia", "Valencian"),
    ("wadegile", "Wade-Giles romanization"),
];

/// Currency names Node knows that the generated `CURRENCIES` table (the supported list) lacks;
/// the other historic codes display as their code.
static EXTRA_CURRENCIES: &[(&str, &str)] = &[
    ("CLF", "Chilean Unit of Account (UF)"),
    ("UYI", "Uruguayan Peso (Indexed Units)"),
    ("UYW", "Uruguayan Nominal Wage Index Unit"),
    ("XAG", "Silver"),
    ("XAU", "Gold"),
    ("XPD", "Palladium"),
    ("XPT", "Platinum"),
    ("XTS", "Testing Currency Code"),
    ("XXX", "Unknown Currency"),
];

/// `Intl.DisplayNames`.
#[derive(Debug, Clone)]
pub(crate) struct DisplayNames {
    locale: String,
    data: DataLocale,
    style: &'static str,
    kind: Type,
    none: bool,
    dialect: bool,
}

type Row3 = (&'static str, &'static str, &'static str);

fn find3(
    base: &'static [Row3],
    gb: &'static [Row3],
    gb_on: bool,
    code: &str,
) -> Option<&'static Row3> {
    if gb_on && let Ok(i) = gb.binary_search_by_key(&code, |e| e.0) {
        return Some(&gb[i]);
    }
    base.binary_search_by_key(&code, |e| e.0)
        .ok()
        .map(|i| &base[i])
}

impl DisplayNames {
    pub(crate) fn new(locales: &[String], o: &dyn OptionsSource) -> Result<Self> {
        let locales = locale::canonicalize_list(locales)?;
        let res = locale::resolve(&locales, &[]);
        get_enum(o, "localeMatcher", &["lookup", "best fit"])?;
        let style = get_enum(o, "style", &["narrow", "short", "long"])?.unwrap_or("long");
        let Some(ty) = get_enum(o, "type", &TYPES)? else {
            return Err(IntlError::type_error("Required option type is missing."));
        };
        let kind = match ty {
            "region" => Type::Region,
            "script" => Type::Script,
            "currency" => Type::Currency,
            "calendar" => Type::Calendar,
            "dateTimeField" => Type::DateTimeField,
            _ => Type::Language,
        };
        let fallback = get_enum(o, "fallback", &["code", "none"])?.unwrap_or("code");
        let ld = get_enum(o, "languageDisplay", &["dialect", "standard"])?.unwrap_or("dialect");
        Ok(DisplayNames {
            locale: res.tag.to_owned(),
            data: res.data,
            style,
            kind,
            none: fallback == "none",
            dialect: ld == "dialect",
        })
    }

    fn gb(&self) -> bool {
        self.data == DataLocale::EnGb
    }

    fn pick(&self, long: &'static str, short: &'static str) -> &'static str {
        if self.style != "long" && !short.is_empty() {
            short
        } else {
            long
        }
    }

    fn fallback(&self, code: String) -> Option<String> {
        if self.none { None } else { Some(code) }
    }

    /// `of(code)`: `Ok(None)` is `undefined`. RangeError for a malformed code.
    pub(crate) fn of(&self, code: &str) -> Result<Option<String>> {
        match self.kind {
            Type::Region => self.of_region(code),
            Type::Script => self.of_script(code),
            Type::Currency => self.of_currency(code),
            Type::Calendar => self.of_calendar(code),
            Type::DateTimeField => self.of_field(code),
            Type::Language => self.of_language(code),
        }
    }

    fn region_name(&self, r: &str) -> Option<&'static str> {
        find3(data::REGIONS, data::REGIONS_GB, self.gb(), r).map(|e| self.pick(e.1, e.2))
    }

    fn script_name(&self, s: &str) -> Option<&'static str> {
        find3(data::SCRIPTS, data::SCRIPTS_GB, self.gb(), s).map(|e| self.pick(e.1, e.2))
    }

    fn of_region(&self, code: &str) -> Result<Option<String>> {
        let b = code.as_bytes();
        let ok = (b.len() == 2 && b.iter().all(u8::is_ascii_alphabetic))
            || (b.len() == 3 && b.iter().all(u8::is_ascii_digit));
        if !ok {
            return Err(IntlError::range(format!("Invalid argument: {code}")));
        }
        let up = code.to_ascii_uppercase();
        Ok(match self.region_name(&up) {
            Some(n) => Some(n.to_owned()),
            None => self.fallback(up),
        })
    }

    fn of_script(&self, code: &str) -> Result<Option<String>> {
        if code.len() != 4 || !code.bytes().all(|b| b.is_ascii_alphabetic()) {
            return Err(IntlError::range(format!("Invalid argument: {code}")));
        }
        let t = format!(
            "{}{}",
            code[..1].to_ascii_uppercase(),
            code[1..].to_ascii_lowercase()
        );
        Ok(match self.script_name(&t) {
            Some(n) => Some(n.to_owned()),
            None => self.fallback(t),
        })
    }

    fn of_currency(&self, code: &str) -> Result<Option<String>> {
        if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_alphabetic()) {
            return Err(IntlError::range(format!("Invalid argument: {code}")));
        }
        let up = code.to_ascii_uppercase();
        let row = if self.gb() {
            data::CURRENCIES_GB
                .binary_search_by_key(&up.as_str(), |e| e.0)
                .ok()
                .map(|i| &data::CURRENCIES_GB[i])
        } else {
            None
        }
        .or_else(|| {
            data::CURRENCIES
                .binary_search_by_key(&up.as_str(), |e| e.0)
                .ok()
                .map(|i| &data::CURRENCIES[i])
        });
        let extra = EXTRA_CURRENCIES
            .binary_search_by_key(&up.as_str(), |e| e.0)
            .ok()
            .map(|i| EXTRA_CURRENCIES[i].1);
        Ok(match row.map(|r| r.6).or(extra) {
            Some(n) => Some(n.to_owned()),
            None => self.fallback(up),
        })
    }

    fn of_calendar(&self, code: &str) -> Result<Option<String>> {
        let ok = !code.is_empty()
            && code.split('-').all(|p| {
                (3..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric())
            });
        if !ok {
            return Err(IntlError::range(format!("Invalid argument: {code}")));
        }
        let lower = code.to_ascii_lowercase();
        Ok(
            match find3(data::CALENDARS, data::CALENDARS_GB, self.gb(), &lower) {
                Some(e) => Some(self.pick(e.1, e.2).to_owned()),
                None => self.fallback(lower),
            },
        )
    }

    fn of_field(&self, code: &str) -> Result<Option<String>> {
        let Ok(i) = data::DATE_TIME_FIELDS.binary_search_by_key(&code, |e| e.0) else {
            return Err(IntlError::range(format!("Invalid argument: {code}")));
        };
        let base = data::DATE_TIME_FIELDS[i];
        let e = if self.gb() {
            data::DATE_TIME_FIELDS_GB
                .binary_search_by_key(&code, |e| e.0)
                .map_or(base, |j| data::DATE_TIME_FIELDS_GB[j])
        } else {
            base
        };
        Ok(Some(
            match self.style {
                "long" => e.1,
                "short" => e.2,
                _ => e.3,
            }
            .to_owned(),
        ))
    }

    fn of_language(&self, code: &str) -> Result<Option<String>> {
        let mut t = LangTag::parse(code)?;
        // Canonical form moves the `posix` variant to `-u-va-posix`; put it back.
        if t.keywords == [("va".to_owned(), "posix".to_owned())] && t.attributes.is_empty() {
            t.keywords.clear();
            t.variants.push("posix".to_owned());
            t.extensions.retain(|e| e.0 != 'u');
        }
        if !t.extensions.is_empty()
            || !t.attributes.is_empty()
            || !t.keywords.is_empty()
            || t.private.is_some()
        {
            return Err(IntlError::range(format!("Invalid argument: {code}")));
        }
        let lang = t.language.as_str();
        let gb = self.gb();
        let mut script = t.script.as_deref();
        let mut region = t.region.as_deref();
        // Dialect names ("British English") cover a language with a script or a region.
        let mut name: Option<&'static str> = None;
        if self.dialect {
            let key = match (script, region) {
                (Some(s), Some(r)) => Some(format!("{lang}-{s}-{r}")),
                (Some(s), None) => Some(format!("{lang}-{s}")),
                (None, Some(r)) => Some(format!("{lang}-{r}")),
                _ => None,
            };
            if let Some(k) = key
                && let Some(e) = find3(data::LANGUAGE_DIALECTS, data::LANGUAGE_DIALECTS_GB, gb, &k)
            {
                name = Some(self.pick(e.1, e.2));
                if script.is_some() && region.is_some() {
                    script = None;
                    region = None;
                } else {
                    script = None;
                    region = None;
                }
            }
        }
        let mut missing = false;
        if name.is_none() {
            name = if lang == "und" {
                Some("root")
            } else {
                find3(data::LANGUAGES, data::LANGUAGES_GB, gb, lang).map(|e| self.pick(e.1, e.2))
            };
        }
        if name.is_none() {
            missing = true;
        }
        let mut rest: Vec<String> = Vec::new();
        if let Some(s) = script {
            match self.script_name(s) {
                Some(n) => rest.push(n.to_owned()),
                None => {
                    missing = true;
                    rest.push(s.to_owned());
                }
            }
        }
        if let Some(r) = region {
            match self.region_name(r) {
                Some(n) => rest.push(n.to_owned()),
                None => {
                    missing = true;
                    rest.push(r.to_owned());
                }
            }
        }
        for v in &t.variants {
            match VARIANTS.binary_search_by_key(&v.as_str(), |e| e.0) {
                Ok(i) => rest.push(VARIANTS[i].1.to_owned()),
                Err(_) => rest.push(v.to_ascii_uppercase()),
            }
        }
        if self.none && (missing || (lang == "und" && t.script.is_none() && t.region.is_none())) {
            return Ok(None);
        }
        let base = name.map_or_else(|| lang.to_owned(), str::to_owned);
        if rest.is_empty() {
            return Ok(Some(base));
        }
        Ok(Some(
            data::LOCALE_PATTERN
                .replace("{0}", &base)
                .replace("{1}", &rest.join(data::LOCALE_SEPARATOR)),
        ))
    }

    pub(crate) fn resolved(&self) -> Vec<(&'static str, ResolvedValue)> {
        let ty = match self.kind {
            Type::Language => "language",
            Type::Region => "region",
            Type::Script => "script",
            Type::Currency => "currency",
            Type::Calendar => "calendar",
            Type::DateTimeField => "dateTimeField",
        };
        let mut v = vec![
            ("locale", ResolvedValue::s(&self.locale)),
            ("style", ResolvedValue::s(self.style)),
            ("type", ResolvedValue::s(ty)),
            (
                "fallback",
                ResolvedValue::s(if self.none { "none" } else { "code" }),
            ),
        ];
        if self.kind == Type::Language {
            v.push((
                "languageDisplay",
                ResolvedValue::s(if self.dialect { "dialect" } else { "standard" }),
            ));
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intl::fixtures::{Tok, err_text, report, resolved_json, rows};

    fn make(loc: &Tok, o: &Tok) -> Result<DisplayNames> {
        if *o == Tok::Null {
            return Err(IntlError::type_error("null"));
        }
        DisplayNames::new(&loc.locales(), o)
    }

    #[test]
    fn spec_hard_requirements() {
        let en = ["en".to_owned()];
        let r = DisplayNames::new(&en, &Tok::parse(r#"{"type":"region"}"#)).unwrap();
        assert_eq!(r.of("CA").unwrap().as_deref(), Some("Canada"));
        let s = DisplayNames::new(&en, &Tok::parse(r#"{"type":"script"}"#)).unwrap();
        assert_eq!(s.of("arab").unwrap().as_deref(), Some("Arabic"));
    }

    #[test]
    fn variants_are_sorted() {
        assert!(VARIANTS.windows(2).all(|w| w[0].0 < w[1].0));
    }

    #[test]
    fn display_fixtures() {
        let all = rows(include_str!("fixtures/display.tsv"));
        let mut bad = Vec::new();
        let mut deviations = Vec::new();
        let mut total = 0;
        for r in &all {
            let (loc, o) = (Tok::parse(&r[1]), Tok::parse(&r[2]));
            if r[0] == "resolved" && loc == Tok::Undef {
                continue; // the default locale is the binding's (Node: de-DE)
            }
            total += 1;
            let got = match make(&loc, &o) {
                Err(e) => err_text(&e),
                Ok(d) if r[0] == "resolved" => resolved_json(&d.resolved()),
                Ok(d) => match d.of(&Tok::parse(&r[3]).to_js_string()) {
                    Err(e) => err_text(&e),
                    Ok(None) => "undefined".to_owned(),
                    Ok(Some(s)) => s,
                },
            };
            if got != r[5] {
                let line = format!(
                    "{} {} {} {} => {got} (want {})",
                    r[0], r[1], r[2], r[3], r[5]
                );
                // Node 25.8 does not case-fold script and region codes ("latn", "us" stay as
                // given); older Node and formatjs's should-polyfill test expect "arab" -> "Arabic".
                let latn =
                    r[2].contains(r#""type":"script""#) && r[3].eq_ignore_ascii_case(r#""latn""#);
                let us =
                    r[2].contains(r#""type":"region""#) && r[3].eq_ignore_ascii_case(r#""us""#);
                if latn || us {
                    deviations.push(line);
                } else {
                    bad.push(line);
                }
            }
        }
        assert_eq!(deviations.len(), 5, "{deviations:?}");
        report("display.tsv", total, &bad, 0);
    }
}
