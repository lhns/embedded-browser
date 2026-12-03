//! BCP 47 locale identifiers (`unicode_locale_id`): validation, canonicalization, negotiation
//! against the two data locales (`en`, `en-GB`) and the logic of `Intl.Locale`.

use super::data;
use super::{IntlError, OptionsSource, Result, get_bool, get_enum, get_string, tz};

/// A parsed, canonicalized locale identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LangTag {
    pub language: String,
    pub script: Option<String>,
    pub region: Option<String>,
    /// Sorted.
    pub variants: Vec<String>,
    /// Other extensions (`t`, `a`, ...): (singleton, content after it), sorted by singleton.
    pub extensions: Vec<(char, String)>,
    /// `-u-` attributes, sorted.
    pub attributes: Vec<String>,
    /// `-u-` keywords (key, value; `""` is true), sorted by key, first duplicate wins.
    pub keywords: Vec<(String, String)>,
    /// The part after `-x-`.
    pub private: Option<String>,
}

fn is_alpha(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_alphabetic())
}

fn is_alnum(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn is_variant(s: &str) -> bool {
    let b = s.as_bytes();
    is_alnum(s) && ((5..=8).contains(&b.len()) || (b.len() == 4 && b[0].is_ascii_digit()))
}

fn title(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_ascii_uppercase().to_string() + &c.as_str().to_ascii_lowercase())
        .unwrap_or_default()
}

fn bad(tag: &str) -> IntlError {
    IntlError::range(format!(
        "Incorrect locale information provided: {}",
        super::clip(tag)
    ))
}

/// The longest language tag looked at: no valid tag is longer, and the checks below (duplicate
/// variants, attributes and keys) are quadratic in the number of subtags.
const MAX_TAG: usize = 255;

/// `language` alias replacements; the replacement may carry a script.
fn language_alias(l: &str) -> Option<(&'static str, Option<&'static str>)> {
    Some(match l {
        "iw" => ("he", None),
        "in" => ("id", None),
        "ji" => ("yi", None),
        "jw" => ("jv", None),
        "mo" => ("ro", None),
        "tl" => ("fil", None),
        "sh" => ("sr", Some("Latn")),
        "cmn" => ("zh", None),
        "yue" => ("yue", None),
        "aam" => ("aas", None),
        "adp" => ("dz", None),
        "ayx" => ("nun", None),
        "bjd" => ("drl", None),
        "ccq" => ("rki", None),
        "gti" => ("nyc", None),
        "kgh" => ("kml", None),
        "ktr" => ("dtp", None),
        "mof" => ("xnt", None),
        "pcr" => ("adx", None),
        "tie" => ("ras", None),
        "tkk" => ("twm", None),
        "tsf" => ("taj", None),
        "xia" => ("acn", None),
        "xmk" => ("mk", None),
        "xmm" => ("min", None),
        "zir" => ("scv", None),
        _ => return None,
    })
}

fn region_alias(r: &str) -> Option<&'static str> {
    Some(match r {
        "BU" => "MM",
        "DD" => "DE",
        "FX" => "FR",
        "UK" => "GB",
        "YU" | "CS" => "RS",
        "TP" => "TL",
        "YD" => "YE",
        "ZR" => "CD",
        _ => return None,
    })
}

fn variant_alias(v: &str) -> &str {
    match v {
        "polytoni" => "polyton",
        "heploc" => "alalc97",
        _ => v,
    }
}

/// Canonical value of a `-u-` keyword (already lower case); `""` means true.
fn keyword_value(key: &str, value: &str) -> String {
    let v = match (key, value) {
        ("ca", "gregorian") => "gregory",
        ("ca", "islamicc") => "islamic-civil",
        ("ca", "ethiopic-amete-alem") => "ethioaa",
        ("co", "dictionary") => "dict",
        ("co", "phonebook") => "phonebk",
        ("co", "traditional") => "trad",
        ("co", "gb2312han") => "gb2312",
        ("ks", "primary") => "level1",
        ("ks", "tertiary") => "level3",
        ("ms", "imperial") => "uksystem",
        // `yes` and `no` are the boolean keys' only; an unknown key keeps its value.
        ("kb" | "kc" | "kh" | "kk" | "kn", "yes") => "true",
        ("kb" | "kc" | "kh" | "kk" | "kn", "no") => "false",
        _ => value,
    };
    if v == "true" {
        String::new()
    } else {
        v.to_owned()
    }
}

impl LangTag {
    /// Parses and canonicalizes; RangeError when not a `unicode_locale_id`.
    pub(crate) fn parse(tag: &str) -> Result<LangTag> {
        if tag.is_empty()
            || tag.len() > MAX_TAG
            || tag.starts_with('-')
            || tag.ends_with('-')
            || !tag.bytes().all(|b| b == b'-' || b.is_ascii_alphanumeric())
        {
            return Err(bad(tag));
        }
        let lower = tag.to_ascii_lowercase();
        let grandfathered = match lower.as_str() {
            "art-lojban" => "jbo",
            "zh-guoyu" => "zh",
            "zh-hakka" => "hak",
            "zh-xiang" => "hsn",
            "no-bok" => "nb",
            "no-nyn" => "nn",
            _ => tag,
        };
        let tag = grandfathered;
        let subs: Vec<&str> = tag.split('-').collect();
        if subs.iter().any(|s| s.is_empty() || s.len() > 8) {
            return Err(bad(tag));
        }
        let mut i = 0;
        let lang = subs[0];
        if !(is_alpha(lang) && matches!(lang.len(), 2 | 3 | 5..=8)) {
            return Err(bad(tag));
        }
        i += 1;
        let mut t = LangTag {
            language: lang.to_ascii_lowercase(),
            script: None,
            region: None,
            variants: Vec::new(),
            extensions: Vec::new(),
            attributes: Vec::new(),
            keywords: Vec::new(),
            private: None,
        };
        if i < subs.len() && subs[i].len() == 4 && is_alpha(subs[i]) {
            t.script = Some(title(subs[i]));
            i += 1;
        }
        if i < subs.len()
            && ((subs[i].len() == 2 && is_alpha(subs[i]))
                || (subs[i].len() == 3 && subs[i].bytes().all(|b| b.is_ascii_digit())))
        {
            t.region = Some(subs[i].to_ascii_uppercase());
            i += 1;
        }
        while i < subs.len() && is_variant(subs[i]) {
            let v = variant_alias(&subs[i].to_ascii_lowercase()).to_owned();
            if t.variants.contains(&v) {
                return Err(bad(tag));
            }
            t.variants.push(v);
            i += 1;
        }
        t.variants.sort();
        let posix = t.variants.iter().position(|v| v == "posix");
        let mut seen: Vec<char> = Vec::new();
        while i < subs.len() {
            let s = subs[i];
            if s.len() != 1 {
                return Err(bad(tag));
            }
            let single = s.as_bytes()[0].to_ascii_lowercase() as char;
            i += 1;
            let start = i;
            if single == 'x' {
                if start >= subs.len() {
                    return Err(bad(tag));
                }
                t.private = Some(subs[start..].join("-").to_ascii_lowercase());
                break;
            }
            while i < subs.len() && subs[i].len() > 1 {
                i += 1;
            }
            let body: Vec<String> = subs[start..i]
                .iter()
                .map(|s| s.to_ascii_lowercase())
                .collect();
            if body.is_empty() || body.iter().any(|b| b.len() < 2) || seen.contains(&single) {
                return Err(bad(tag));
            }
            seen.push(single);
            match single {
                'u' => t.unicode_extension(&body).ok_or_else(|| bad(tag))?,
                't' => {
                    let c = transformed(&body).ok_or_else(|| bad(tag))?;
                    t.extensions.push(('t', c));
                }
                _ => t.extensions.push((single, body.join("-"))),
            }
        }
        t.extensions.sort();
        if let Some(i) = posix {
            // The variant `posix` is `-u-va-posix` canonically.
            t.variants.remove(i);
            if t.keyword("va").is_none() {
                t.keywords.push(("va".to_owned(), "posix".to_owned()));
                t.keywords.sort();
            }
        }
        t.apply_aliases();
        Ok(t)
    }

    fn unicode_extension(&mut self, body: &[String]) -> Option<()> {
        let mut i = 0;
        while i < body.len() && body[i].len() >= 3 && is_alnum(&body[i]) {
            if !self.attributes.contains(&body[i]) {
                self.attributes.push(body[i].clone());
            }
            i += 1;
        }
        self.attributes.sort();
        let mut kws: Vec<(String, String)> = Vec::new();
        while i < body.len() {
            let key = &body[i];
            if key.len() != 2
                || !is_alnum(key)
                || !key.as_bytes()[1..].iter().all(u8::is_ascii_alphanumeric)
            {
                return None;
            }
            i += 1;
            let start = i;
            while i < body.len() && body[i].len() >= 3 {
                i += 1;
            }
            let value = body[start..i].join("-");
            if !kws.iter().any(|(k, _)| k == key) {
                kws.push((key.clone(), keyword_value(key, &value)));
            }
        }
        kws.sort();
        self.keywords = kws;
        Some(())
    }

    fn apply_aliases(&mut self) {
        if let Some((l, script)) = language_alias(&self.language) {
            self.language = l.to_owned();
            if self.script.is_none() {
                self.script = script.map(str::to_owned);
            }
        }
        if let Some(r) = self.region.as_deref().and_then(region_alias) {
            self.region = Some(r.to_owned());
        }
    }

    /// `language[-script][-region][-variants]`.
    pub(crate) fn base_name(&self) -> String {
        let mut s = self.language.clone();
        for p in [&self.script, &self.region].into_iter().flatten() {
            s.push('-');
            s.push_str(p);
        }
        for v in &self.variants {
            s.push('-');
            s.push_str(v);
        }
        s
    }

    /// The canonical string.
    pub(crate) fn to_tag(&self) -> String {
        let mut s = self.base_name();
        let has_u = !self.attributes.is_empty() || !self.keywords.is_empty();
        let mut exts: Vec<(char, String)> = self.extensions.clone();
        if has_u {
            let mut u = self.attributes.join("-");
            for (k, v) in &self.keywords {
                if !u.is_empty() {
                    u.push('-');
                }
                u.push_str(k);
                if !v.is_empty() {
                    u.push('-');
                    u.push_str(v);
                }
            }
            exts.push(('u', u));
            exts.sort();
        }
        for (c, body) in exts {
            s.push('-');
            s.push(c);
            s.push('-');
            s.push_str(&body);
        }
        if let Some(p) = &self.private {
            s.push_str("-x-");
            s.push_str(p);
        }
        s
    }

    pub(crate) fn keyword(&self, key: &str) -> Option<&str> {
        self.keywords
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    fn set_keyword(&mut self, key: &str, value: Option<&str>) {
        self.keywords.retain(|(k, _)| k != key);
        if let Some(v) = value {
            self.keywords.push((key.to_owned(), keyword_value(key, v)));
            self.keywords.sort();
        }
    }
}

/// The body of a `-t-` extension: `[tlang] (tkey tvalue+)*`, lower case, fields sorted by key.
fn transformed(body: &[String]) -> Option<String> {
    let is_tkey = |s: &str| {
        s.len() == 2 && s.as_bytes()[0].is_ascii_alphabetic() && s.as_bytes()[1].is_ascii_digit()
    };
    let first_key = body.iter().position(|s| is_tkey(s)).unwrap_or(body.len());
    let tlang = &body[..first_key];
    if !tlang.is_empty() {
        let lang = &tlang[0];
        if !(is_alpha(lang) && matches!(lang.len(), 2 | 3 | 5..=8)) {
            return None;
        }
        let mut j = 1;
        if j < tlang.len() && tlang[j].len() == 4 && is_alpha(&tlang[j]) {
            j += 1;
        }
        if j < tlang.len()
            && ((tlang[j].len() == 2 && is_alpha(&tlang[j]))
                || (tlang[j].len() == 3 && tlang[j].bytes().all(|b| b.is_ascii_digit())))
        {
            j += 1;
        }
        if !tlang[j..].iter().all(|v| is_variant(v)) {
            return None;
        }
    }
    let mut fields: Vec<(String, String)> = Vec::new();
    let mut i = first_key;
    while i < body.len() {
        let key = body[i].clone();
        i += 1;
        let start = i;
        while i < body.len() && !is_tkey(&body[i]) {
            if body[i].len() < 3 {
                return None;
            }
            i += 1;
        }
        if start == i {
            return None;
        }
        fields.push((key, body[start..i].join("-")));
    }
    fields.sort();
    let mut out = tlang.join("-");
    for (k, v) in fields {
        if !out.is_empty() {
            out.push('-');
        }
        out.push_str(&k);
        out.push('-');
        out.push_str(&v);
    }
    Some(out)
}

/// `Intl.getCanonicalLocales(tag)` for one tag.
pub(crate) fn canonicalize(tag: &str) -> Result<String> {
    LangTag::parse(tag).map(|t| t.to_tag())
}

/// CanonicalizeLocaleList over the already collected strings: duplicates dropped, order kept.
pub(crate) fn canonicalize_list<S: AsRef<str>>(tags: &[S]) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for t in tags {
        let c = canonicalize(t.as_ref())?;
        if seen.insert(c.clone()) {
            out.push(c);
        }
    }
    Ok(out)
}

/// The two locales with data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DataLocale {
    En,
    EnGb,
}

impl DataLocale {
    /// Index into the locale-indexed tables of `data`.
    pub(crate) fn index(self) -> usize {
        self as usize
    }
}

/// Supported values of the `-u-` keys (relevantExtensionKeys), after lower-casing.
pub(crate) fn supported_keyword(key: &str, value: &str) -> bool {
    match key {
        "ca" => value == "gregory",
        "nu" => value == "latn",
        "hc" => matches!(value, "h11" | "h12" | "h23" | "h24"),
        "co" => matches!(value, "emoji" | "eor"),
        "kn" => matches!(value, "" | "false"),
        "kf" => matches!(value, "upper" | "lower" | "false"),
        _ => false,
    }
}

/// The result of negotiating a requested locale list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Resolved {
    pub data: DataLocale,
    /// `en`, `en-US` or `en-GB` (no extensions).
    pub tag: &'static str,
    /// The requested `-u-` keywords this constructor supports, by key.
    pub keywords: Vec<(&'static str, String)>,
}

impl Resolved {
    pub(crate) fn keyword(&self, key: &str) -> Option<&str> {
        self.keywords
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.as_str())
    }

    /// The tag with the given keywords (those that took effect), as `resolvedOptions().locale`.
    pub(crate) fn locale_with(&self, kept: &[(&str, &str)]) -> String {
        let mut s = self.tag.to_owned();
        if !kept.is_empty() {
            let mut kept = kept.to_vec();
            kept.sort();
            s.push_str("-u");
            for (k, v) in kept {
                s.push('-');
                s.push_str(k);
                if !v.is_empty() {
                    s.push('-');
                    s.push_str(v);
                }
            }
        }
        s
    }
}

/// Negotiation (ADR 0021): the first requested tag whose language is `en` picks the data
/// (`en-GB` -> en-GB, `en-US` -> en-US, other `en-XX` -> en); none -> `en`. `keys` are the
/// extension keys the caller supports.
pub(crate) fn resolve(requested: &[String], keys: &[&'static str]) -> Resolved {
    for r in requested {
        let Ok(t) = LangTag::parse(r) else { continue };
        if t.language != "en" {
            continue;
        }
        let (data, tag) = match t.region.as_deref() {
            Some("GB") => (DataLocale::EnGb, "en-GB"),
            Some("US") => (DataLocale::En, "en-US"),
            _ => (DataLocale::En, "en"),
        };
        let keywords = keys
            .iter()
            .filter_map(|k| {
                let v = t.keyword(k)?;
                supported_keyword(k, v).then(|| (*k, v.to_owned()))
            })
            .collect();
        return Resolved {
            data,
            tag,
            keywords,
        };
    }
    Resolved {
        data: DataLocale::En,
        tag: "en",
        keywords: Vec::new(),
    }
}

// ---- Intl.Locale ----

fn bytes_str(b: &[u8]) -> &str {
    let end = b.iter().position(|c| *c == 0).unwrap_or(b.len());
    core::str::from_utf8(&b[..end]).unwrap_or("")
}

fn likely_subtags(l: &LangTag) -> (Option<String>, Option<String>, String) {
    // Returns (script, region, language) filled in from the likely-subtags tables.
    let lang = l.language.as_str();
    let (mut script, mut region, mut language) =
        (l.script.clone(), l.region.clone(), l.language.clone());
    if lang == "und" {
        if let Some(r) = &l.region {
            if let Some((_, lg, sc)) = data::LIKELY_REGION.iter().find(|e| bytes_str(&e.0) == r) {
                language = bytes_str(lg).to_owned();
                if script.is_none() {
                    script = Some(bytes_str(sc).to_owned()).filter(|s| !s.is_empty());
                }
            }
        } else if let Some(s) = &l.script {
            if let Some((_, lg, rg)) = data::LIKELY_SCRIPT.iter().find(|e| bytes_str(&e.0) == s) {
                language = bytes_str(lg).to_owned();
                region = Some(bytes_str(rg).to_owned()).filter(|s| !s.is_empty());
            }
        } else {
            language = "en".to_owned();
            script = Some("Latn".to_owned());
            region = Some("US".to_owned());
        }
        if language != "und" {
            // Fill what is still missing from the language's own entry.
            if let Some((_, sc, rg)) = data::LIKELY_LANG
                .iter()
                .find(|e| bytes_str(&e.0) == language)
            {
                if script.is_none() {
                    script = Some(bytes_str(sc).to_owned()).filter(|s| !s.is_empty());
                }
                if region.is_none() {
                    region = Some(bytes_str(rg).to_owned()).filter(|s| !s.is_empty());
                }
            }
        }
        return (script, region, language);
    }
    let Some((_, dsc, drg)) = data::LIKELY_LANG.iter().find(|e| bytes_str(&e.0) == lang) else {
        return (script, region, language);
    };
    if script.is_none() {
        script = match &region {
            Some(r) => data::LIKELY_LANG_REGION
                .iter()
                .find(|e| bytes_str(&e.0) == lang && bytes_str(&e.1) == r)
                .map(|e| bytes_str(&e.2).to_owned())
                .or_else(|| Some(bytes_str(dsc).to_owned()).filter(|s| !s.is_empty())),
            None => Some(bytes_str(dsc).to_owned()).filter(|s| !s.is_empty()),
        };
    }
    if region.is_none() {
        region = match &script {
            Some(s) => data::LIKELY_LANG_SCRIPT
                .iter()
                .find(|e| bytes_str(&e.0) == lang && bytes_str(&e.1) == s)
                .map(|e| bytes_str(&e.2).to_owned())
                .or_else(|| Some(bytes_str(drg).to_owned()).filter(|s| !s.is_empty())),
            None => Some(bytes_str(drg).to_owned()).filter(|s| !s.is_empty()),
        };
    }
    (script, region, language)
}

/// Week description of a region.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WeekInfo {
    /// 1 = Monday .. 7 = Sunday.
    pub first_day: u8,
    pub weekend: Vec<u8>,
}

const RTL_SCRIPTS: &[&str] = &[
    "Arab", "Hebr", "Thaa", "Syrc", "Nkoo", "Adlm", "Rohg", "Mand", "Samr",
];

/// The `Intl.Locale` object's state and logic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Locale(pub LangTag);

impl Locale {
    /// `new Intl.Locale(tag, options)`: the tag is already a string (the binding takes the
    /// string or the other Locale's `toString()`), options are read in spec order.
    pub(crate) fn new(tag: &str, options: &dyn OptionsSource) -> Result<Locale> {
        let mut t = LangTag::parse(tag)?;
        if let Some(l) = get_string(options, "language")? {
            if !(is_alpha(&l) && matches!(l.len(), 2 | 3 | 5..=8)) {
                return Err(IntlError::range("Incorrect locale information provided"));
            }
            t.language = l.to_ascii_lowercase();
        }
        if let Some(s) = get_string(options, "script")? {
            if !(s.len() == 4 && is_alpha(&s)) {
                return Err(IntlError::range("Incorrect locale information provided"));
            }
            t.script = Some(title(&s));
        }
        if let Some(r) = get_string(options, "region")? {
            if !((r.len() == 2 && is_alpha(&r))
                || (r.len() == 3 && r.bytes().all(|b| b.is_ascii_digit())))
            {
                return Err(IntlError::range("Incorrect locale information provided"));
            }
            t.region = Some(r.to_ascii_uppercase());
        }
        t.apply_aliases();
        for (opt, key) in [("calendar", "ca"), ("collation", "co")] {
            if let Some(v) = get_string(options, opt)? {
                t.set_keyword(key, Some(&type_sequence(&v)?));
            }
        }
        if let Some(h) = get_enum(options, "hourCycle", &["h11", "h12", "h23", "h24"])? {
            t.set_keyword("hc", Some(h));
        }
        if let Some(c) = get_enum(options, "caseFirst", &["upper", "lower", "false"])? {
            t.set_keyword("kf", Some(c));
        }
        if let Some(n) = get_bool(options, "numeric")? {
            t.set_keyword("kn", Some(if n { "true" } else { "false" }));
        }
        if let Some(n) = get_string(options, "numberingSystem")? {
            t.set_keyword("nu", Some(&type_sequence(&n)?));
        }
        if let Some(d) = get_string(options, "firstDayOfWeek")? {
            t.set_keyword("fw", Some(first_day_keyword(&d)?));
        }
        Ok(Locale(t))
    }

    pub(crate) fn language(&self) -> &str {
        &self.0.language
    }

    pub(crate) fn script(&self) -> Option<&str> {
        self.0.script.as_deref()
    }

    pub(crate) fn region(&self) -> Option<&str> {
        self.0.region.as_deref()
    }

    /// The variants joined by `-`, `None` when there are none.
    pub(crate) fn variants(&self) -> Option<String> {
        (!self.0.variants.is_empty()).then(|| self.0.variants.join("-"))
    }

    /// Node folds the `posix` variant (`-u-va-posix`) into the base name.
    pub(crate) fn base_name(&self) -> String {
        let mut s = self.0.base_name();
        if self.0.keyword("va") == Some("posix") {
            s.push_str("-u-va-posix");
        }
        s
    }

    pub(crate) fn calendar(&self) -> Option<&str> {
        self.0.keyword("ca")
    }

    pub(crate) fn collation(&self) -> Option<&str> {
        self.0.keyword("co")
    }

    pub(crate) fn hour_cycle(&self) -> Option<&str> {
        self.0.keyword("hc")
    }

    pub(crate) fn case_first(&self) -> Option<&str> {
        self.0
            .keyword("kf")
            .map(|v| if v.is_empty() { "upper" } else { v })
    }

    /// `numeric`: true when `kn` is present and not `false`.
    pub(crate) fn numeric(&self) -> bool {
        self.0.keyword("kn").is_some_and(|v| v != "false")
    }

    pub(crate) fn numbering_system(&self) -> Option<&str> {
        self.0.keyword("nu")
    }

    pub(crate) fn first_day_of_week(&self) -> Option<&str> {
        self.0.keyword("fw")
    }

    pub(crate) fn maximize(&self) -> Locale {
        let (script, region, language) = likely_subtags(&self.0);
        let mut t = self.0.clone();
        t.language = language;
        t.script = script;
        t.region = region;
        Locale(t)
    }

    pub(crate) fn minimize(&self) -> Locale {
        if self.0.language == "und" && self.0.region.is_none() {
            // `und` takes the likely language; a script that is not that language's own keeps
            // the tag as it is (`und-Hant`), as ICU does.
            let r = Locale(self.maximize().0).minimize();
            return if r.0.script.is_some() || r.0.region.is_some() {
                self.clone()
            } else {
                r
            };
        }
        let max = self.maximize();
        let (script, region) = (max.0.script.clone(), max.0.region.clone());
        let mut candidates = vec![(None, None)];
        candidates.push((None, region.clone()));
        candidates.push((script.clone(), None));
        let mut t = max.0.clone();
        for (s, r) in candidates {
            let mut c = max.0.clone();
            c.script = s;
            c.region = r;
            if Locale(c.clone()).maximize().0.base_name() == max.0.base_name() {
                t = c;
                break;
            }
        }
        Locale(t)
    }

    /// The region: the tag's own, or the likely one.
    fn region_or_likely(&self) -> Option<String> {
        self.0.region.clone().or_else(|| self.maximize().0.region)
    }

    pub(crate) fn get_calendars(&self) -> Vec<&'static str> {
        vec!["gregory"]
    }

    pub(crate) fn get_collations(&self) -> Vec<&'static str> {
        match self.collation() {
            Some("emoji") => vec!["emoji"],
            Some("eor") => vec!["eor"],
            _ => vec!["emoji", "eor"],
        }
    }

    pub(crate) fn get_numbering_systems(&self) -> Vec<&'static str> {
        vec!["latn"]
    }

    pub(crate) fn get_hour_cycles(&self) -> Vec<&'static str> {
        if let Some(h) = self.hour_cycle() {
            return ["h11", "h12", "h23", "h24"]
                .into_iter()
                .filter(|c| *c == h)
                .collect();
        }
        let region = self.region_or_likely().unwrap_or_default();
        let set = data::HOUR_CYCLE_REGION
            .iter()
            .find(|e| bytes_str(&e.0) == region)
            .map_or(data::HOUR_CYCLE_DEFAULT, |e| e.1 as usize);
        data::HOUR_CYCLE_SETS[set].to_vec()
    }

    pub(crate) fn get_time_zones(&self) -> Option<Vec<String>> {
        let region = self.0.region.as_deref()?;
        let mut v: Vec<String> = tz::country_zones(region)
            .map(|z| match tz::TimeZone::parse(z.name()) {
                Some(tz::TimeZone::Named(c)) => c.name().to_owned(),
                _ => z.name().to_owned(),
            })
            .collect();
        v.sort();
        v.dedup();
        Some(v)
    }

    pub(crate) fn get_text_info(&self) -> &'static str {
        let script = self.maximize().0.script.unwrap_or_default();
        if RTL_SCRIPTS.contains(&script.as_str()) {
            "rtl"
        } else {
            "ltr"
        }
    }

    pub(crate) fn get_week_info(&self) -> WeekInfo {
        let region = self.region_or_likely().unwrap_or_default();
        let set = data::WEEK_REGION
            .iter()
            .find(|e| bytes_str(&e.0) == region)
            .map_or(data::WEEK_DEFAULT, |e| e.1 as usize);
        let (first, w0, w1) = data::WEEK_SETS[set];
        let first = match self.first_day_of_week() {
            Some(d) => FIRST_DAYS
                .iter()
                .position(|x| *x == d)
                .map_or(first, |i| i as u8 + 1),
            None => first,
        };
        let weekend = if w0 == w1 {
            vec![w0]
        } else {
            (w0..=w1).collect()
        };
        WeekInfo {
            first_day: first,
            weekend,
        }
    }
}

impl core::fmt::Display for Locale {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0.to_tag())
    }
}

const FIRST_DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

fn first_day_keyword(d: &str) -> Result<&'static str> {
    let d = d.to_ascii_lowercase();
    let i = if let Ok(n) = d.parse::<usize>() {
        // 0 and 7 are Sunday, 1 Monday.
        if n > 7 {
            return Err(IntlError::range("Incorrect locale information provided"));
        }
        (n + 6) % 7
    } else {
        FIRST_DAYS
            .iter()
            .position(|x| *x == d)
            .ok_or_else(|| IntlError::range("Incorrect locale information provided"))?
    };
    Ok(FIRST_DAYS[i])
}

/// `(3*8alphanum) *("-" (3*8alphanum))`, lower case.
fn type_sequence(s: &str) -> Result<String> {
    if s.split('-')
        .all(|p| (3..=8).contains(&p.len()) && is_alnum(p))
    {
        Ok(s.to_ascii_lowercase())
    } else {
        Err(IntlError::range("Incorrect locale information provided"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intl::fixtures::{Kv, rows};

    #[test]
    fn formatjs_canonicalization_probes() {
        for (tag, want) in [
            ("en-u-aa-yes", "en-u-aa-yes"),
            ("en-u-kn-yes", "en-u-kn"),
            ("en-atom1", "en-atom1"),
            ("und-x-private", "und-x-private"),
        ] {
            assert_eq!(canonicalize(tag).unwrap(), want);
        }
        let l = Locale::new("en-US-posix", &Kv::parse("")).unwrap();
        assert_eq!(l.to_string(), "en-US-u-va-posix");
        assert_eq!(
            Locale::new("en-atom1", &Kv::parse("")).unwrap().to_string(),
            "en-atom1"
        );
    }

    #[test]
    fn canonical_locales_match_node() {
        let mut bad_rows = Vec::new();
        for r in rows(include_str!("fixtures/canon.tsv")) {
            // The one deliberate difference: Node drops `yes` of an unknown key, which
            // formatjs's should-polyfill test calls a bug (docs/js/intl.md).
            if r[0] == "en-u-aa-yes" {
                continue;
            }
            let got = match canonicalize(&r[0]) {
                Ok(s) => s,
                Err(_) => "!RangeError".to_owned(),
            };
            if got != r[1] {
                bad_rows.push(format!("{:?}: got {got:?}, node {:?}", r[0], r[1]));
            }
        }
        assert!(bad_rows.is_empty(), "{}", bad_rows.join("\n"));
    }

    #[test]
    fn list_dedupes() {
        let l = canonicalize_list(&["EN-us", "en-US", "de"]).unwrap();
        assert_eq!(l, ["en-US", "de"]);
        assert!(canonicalize_list(&["en", "e"]).is_err());
    }

    #[test]
    fn negotiation() {
        let r = |l: &[&str]| {
            resolve(
                &l.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
                &["ca", "hc", "nu"],
            )
        };
        assert_eq!(r(&["en-GB"]).data, DataLocale::EnGb);
        assert_eq!(r(&["de", "en-US"]).tag, "en-US");
        assert_eq!(r(&["en-AU"]).tag, "en");
        assert_eq!(r(&["fr"]).tag, "en");
        assert_eq!(r(&[]).tag, "en");
        let k = r(&["en-GB-u-hc-h12-ca-buddhist-nu-latn"]);
        assert_eq!(
            k.keywords,
            [("hc", "h12".to_owned()), ("nu", "latn".to_owned())]
        );
        assert_eq!(k.locale_with(&[("hc", "h12")]), "en-GB-u-hc-h12");
    }

    #[test]
    fn locale_objects_match_node() {
        let mut bad_rows = Vec::new();
        for r in rows(include_str!("fixtures/locale.tsv")) {
            let opts = Kv::parse(&r[1]);
            let got = match Locale::new(&r[0], &NumericOpts(opts)) {
                Ok(l) => l,
                Err(_) => {
                    if r.get(2).map(String::as_str) != Some("!RangeError") {
                        bad_rows.push(format!("{} {}: error, node {:?}", r[0], r[1], r[2]));
                    }
                    continue;
                }
            };
            let mut mine: Vec<(&str, String)> = Vec::new();
            let mut add = |k: &'static str, v: Option<String>| {
                if let Some(v) = v {
                    mine.push((k, v));
                }
            };
            add("toString", Some(got.to_string()));
            add("baseName", Some(got.base_name()));
            add("language", Some(got.language().to_owned()));
            add("script", got.script().map(str::to_owned));
            add("region", got.region().map(str::to_owned));
            add("calendar", got.calendar().map(str::to_owned));
            add("collation", got.collation().map(str::to_owned));
            add("hourCycle", got.hour_cycle().map(str::to_owned));
            add("caseFirst", got.case_first().map(str::to_owned));
            add("numeric", Some(got.numeric().to_string()));
            add("numberingSystem", got.numbering_system().map(str::to_owned));
            add("firstDayOfWeek", got.first_day_of_week().map(str::to_owned));
            add("maximize", Some(got.maximize().to_string()));
            add("minimize", Some(got.minimize().to_string()));
            add("hourCycles", Some(got.get_hour_cycles().join(",")));
            add("timeZones", got.get_time_zones().map(|v| v.join(",")));
            add("direction", Some(got.get_text_info().to_owned()));
            let w = got.get_week_info();
            add("firstDay", Some(w.first_day.to_string()));
            add(
                "weekend",
                Some(
                    w.weekend
                        .iter()
                        .map(u8::to_string)
                        .collect::<Vec<_>>()
                        .join(","),
                ),
            );
            add("variants", got.variants());
            // calendars, collations and numberingSystems differ per language (only English has
            // data here); they are checked for `en` only.
            let english = got.language() == "en";
            if english {
                add("calendars", Some(got.get_calendars().join(",")));
                add("collations", Some(got.get_collations().join(",")));
                add(
                    "numberingSystems",
                    Some(got.get_numbering_systems().join(",")),
                );
            }
            let node: Vec<(&str, &str)> = r[2..].iter().filter_map(|f| f.split_once('=')).collect();
            for (k, v) in &node {
                if !english
                    && matches!(
                        *k,
                        "calendars" | "collations" | "numberingSystems" | "hourCycles"
                    )
                {
                    continue;
                }
                match mine.iter().find(|(mk, _)| mk == k) {
                    Some((_, mv)) if mv == v => {}
                    Some((_, mv)) => {
                        bad_rows.push(format!("{} {}: {k} got {mv}, node {v}", r[0], r[1]))
                    }
                    None => bad_rows.push(format!("{} {}: {k} missing, node {v}", r[0], r[1])),
                }
            }
            for (k, v) in &mine {
                if *k == "numeric" && *v == "false"
                    || *k == "timeZones"
                    || node.iter().any(|(nk, _)| nk == k)
                {
                    continue;
                }
                bad_rows.push(format!("{} {}: {k}={v} but node has none", r[0], r[1]));
            }
        }
        assert!(
            bad_rows.is_empty(),
            "{} mismatches:\n{}",
            bad_rows.len(),
            bad_rows.join("\n")
        );
    }

    /// Options of the fixture rows: `numeric=true` is a boolean.
    struct NumericOpts(Kv);

    impl OptionsSource for NumericOpts {
        fn get_string(&self, n: &str) -> Result<Option<String>> {
            self.0.get_string(n)
        }
        fn get_bool(&self, n: &str) -> Result<Option<bool>> {
            self.0.get_bool(n)
        }
        fn get_number(&self, n: &str) -> Result<Option<f64>> {
            self.0.get_number(n)
        }
    }
}
