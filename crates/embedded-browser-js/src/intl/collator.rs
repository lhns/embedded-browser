//! `Intl.Collator` for English: a compact approximation of the CLDR root collation (UCA with
//! the DUCET order of ASCII punctuation, digits, Latin letters with accents, then other scripts
//! by code point). Strings are compared at the primary (letters), secondary (accents) and
//! tertiary (case, compatibility forms) levels as `sensitivity` asks.

use super::collation_data::DECOMP;
use super::locale;
use super::{IntlError, OptionsSource, ResolvedValue, Result, get_bool, get_enum, get_string};

/// ASCII punctuation in the root order (all variable).
const PUNCT: &str = "_-,;:!?.'\"()[]{}@*/\\&#%";
/// ASCII symbols that are not punctuation.
const SYMBOLS: &str = "`^+<=>|~";
/// Combining marks in the root secondary order; others follow by code point.
const MARKS: [u32; 15] = [
    0x301, 0x300, 0x306, 0x302, 0x30C, 0x30A, 0x308, 0x30B, 0x303, 0x307, 0x335, 0x338, 0x327,
    0x328, 0x304,
];

const G_WS: u32 = 1 << 24;
const G_PUNCT: u32 = 2 << 24;
const G_PUNCT_OTHER: u32 = 3 << 24;
const G_SYM: u32 = 4 << 24;
const G_SYM_OTHER: u32 = 5 << 24;
const G_CUR: u32 = 6 << 24;
const G_DIGIT: u32 = 7 << 24;
const G_LATIN: u32 = 8 << 24;
const G_OTHER: u32 = 9 << 24;
/// U+FFFD (what a lone surrogate reads as) sorts after everything, as in ICU.
const G_REPLACEMENT: u32 = 10 << 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sensitivity {
    Base,
    Accent,
    Case,
    Variant,
}

#[derive(Debug, Clone, Copy)]
struct Ce {
    p: u32,
    s: u16,
    /// 0 lower, 1 compatibility form, +2 upper.
    t: u8,
    upper: bool,
    variable: bool,
}

/// `Intl.Collator`.
#[derive(Debug, Clone)]
pub(crate) struct Collator {
    locale: String,
    search: bool,
    sensitivity: Sensitivity,
    ignore_punctuation: bool,
    collation: &'static str,
    numeric: bool,
    case_first: &'static str,
}

fn is_punct_other(c: u32) -> bool {
    matches!(c, 0xA1 | 0xA7 | 0xAB | 0xB6 | 0xB7 | 0xBB | 0xBF)
        || (0x2010..=0x2027).contains(&c)
        || (0x2030..=0x205E).contains(&c)
        || (0x3001..=0x3003).contains(&c)
        || (0x3008..=0x3011).contains(&c)
}

fn mark_rank(c: u32) -> u16 {
    match MARKS.iter().position(|m| *m == c) {
        Some(i) => 0x21 + i as u16,
        None => 0x40 + (c - 0x300) as u16,
    }
}

fn latin(c: char, compat: bool, extra: u32) -> Ce {
    let lower = c.to_ascii_lowercase();
    let upper = c.is_ascii_uppercase();
    Ce {
        p: G_LATIN | ((lower as u32 - 'a' as u32) * 4 + 1 + extra),
        s: 0x20,
        t: u8::from(compat) + if upper { 2 } else { 0 },
        upper,
        variable: false,
    }
}

fn mark(c: u32) -> Ce {
    Ce {
        p: 0,
        s: mark_rank(c),
        t: 0,
        upper: false,
        variable: false,
    }
}

fn simple(p: u32, compat: bool, variable: bool) -> Ce {
    Ce {
        p,
        s: 0x20,
        t: u8::from(compat),
        upper: false,
        variable,
    }
}

impl Collator {
    pub(crate) fn new(locales: &[String], o: &dyn OptionsSource) -> Result<Self> {
        let locales = locale::canonicalize_list(locales)?;
        let res = locale::resolve(&locales, &["co", "kf", "kn"]);
        let usage = get_enum(o, "usage", &["sort", "search"])?.unwrap_or("sort");
        get_enum(o, "localeMatcher", &["lookup", "best fit"])?;
        let co_opt = get_string(o, "collation")?;
        if let Some(v) = &co_opt
            && !v
                .split('-')
                .all(|p| (3..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            return Err(IntlError::range(format!("Invalid collation : {v}")));
        }
        let numeric_opt = get_bool(o, "numeric")?;
        let case_opt = get_enum(o, "caseFirst", &["upper", "lower", "false"])?;
        let sens = get_enum(o, "sensitivity", &["base", "accent", "case", "variant"])?;
        let ignore = get_bool(o, "ignorePunctuation")?;

        let mut kept: Vec<(&str, String)> = Vec::new();
        // co: a supported option value wins and is added to the locale.
        let co_kw = res.keyword("co");
        let option_co = co_opt
            .as_deref()
            .filter(|v| locale::supported_keyword("co", v));
        let collation: &'static str = match option_co.or(co_kw) {
            Some("eor") => "eor",
            Some("emoji") => "emoji",
            _ => "default",
        };
        if collation != "default" {
            kept.push(("co", collation.to_owned()));
        }
        let kn_kw = res.keyword("kn").map(|v| v != "false");
        let numeric = numeric_opt.or(kn_kw).unwrap_or(false);
        if let Some(k) = res.keyword("kn")
            && numeric_opt.is_none_or(|n| Some(n) == kn_kw)
        {
            kept.push(("kn", k.to_owned()));
        }
        let kf_kw = res.keyword("kf");
        let case_first: &'static str = match case_opt.or(kf_kw) {
            Some("upper") => "upper",
            Some("lower") => "lower",
            _ => "false",
        };
        if let Some(k) = kf_kw
            && case_opt.is_none_or(|c| c == k)
        {
            kept.push(("kf", k.to_owned()));
        }
        let kept: Vec<(&str, &str)> = kept.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let tag = if res.tag == "en-GB" { "en" } else { res.tag };
        let base = locale::Resolved { tag, ..res.clone() };
        Ok(Collator {
            locale: base.locale_with(&kept),
            search: usage == "search",
            sensitivity: match sens {
                Some("base") => Sensitivity::Base,
                Some("accent") => Sensitivity::Accent,
                Some("case") => Sensitivity::Case,
                _ => Sensitivity::Variant,
            },
            ignore_punctuation: ignore.unwrap_or(false),
            collation,
            numeric,
            case_first,
        })
    }

    pub(crate) fn resolved(&self) -> Vec<(&'static str, ResolvedValue)> {
        vec![
            ("locale", ResolvedValue::s(&self.locale)),
            (
                "usage",
                ResolvedValue::s(if self.search { "search" } else { "sort" }),
            ),
            (
                "sensitivity",
                ResolvedValue::s(match self.sensitivity {
                    Sensitivity::Base => "base",
                    Sensitivity::Accent => "accent",
                    Sensitivity::Case => "case",
                    Sensitivity::Variant => "variant",
                }),
            ),
            (
                "ignorePunctuation",
                ResolvedValue::Bool(self.ignore_punctuation),
            ),
            ("collation", ResolvedValue::s(self.collation)),
            ("numeric", ResolvedValue::Bool(self.numeric)),
            ("caseFirst", ResolvedValue::s(self.case_first)),
        ]
    }

    fn push_char(&self, c: char, compat: bool, out: &mut Vec<Ce>) {
        let u = c as u32;
        match c {
            '\u{AD}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2060}'
            | '\u{FEFF}'
            | '\0'..='\u{8}'
            | '\u{E}'..='\u{1F}'
            | '\u{7F}'..='\u{9F}' => {}
            '\u{300}'..='\u{36F}' => out.push(mark(u)),
            '\t'..='\r' => out.push(simple(G_WS | (u - 9), compat, true)),
            ' ' => out.push(simple(G_WS | 0x10, compat, true)),
            '\u{A0}' => out.push(simple(G_WS | 0x10, true, true)),
            '\u{2000}'..='\u{200A}' | '\u{3000}' | '\u{2028}' | '\u{2029}' => {
                out.push(simple(G_WS | 0x10, true, true));
            }
            'a'..='z' | 'A'..='Z' => out.push(latin(c, compat, 0)),
            '0'..='9' => out.push(simple(G_DIGIT | 0x20000 | (u - '0' as u32), compat, false)),
            '$' => out.push(simple(G_CUR, compat, false)),
            _ => {
                if let Some(i) = PUNCT.find(c) {
                    out.push(simple(G_PUNCT | i as u32, compat, true));
                } else if let Some(i) = SYMBOLS.find(c) {
                    out.push(simple(G_SYM | i as u32, compat, false));
                } else if let Ok(i) = DECOMP.binary_search_by_key(&u, |e| e.0) {
                    for d in DECOMP[i].1.chars() {
                        self.push_char(d, DECOMP[i].2 == 1 || compat, out);
                    }
                } else {
                    self.push_special(c, compat, out);
                }
            }
        }
    }

    fn push_special(&self, c: char, compat: bool, out: &mut Vec<Ce>) {
        let u = c as u32;
        let expand = |s: &str, out: &mut Vec<Ce>| {
            for d in s.chars() {
                let mut ce = latin(d, true, 0);
                ce.upper = c.is_uppercase();
                ce.t = 1 + if ce.upper { 2 } else { 0 };
                out.push(ce);
            }
        };
        match c {
            'æ' | 'Æ' => expand(if c == 'æ' { "ae" } else { "AE" }, out),
            'œ' | 'Œ' => expand(if c == 'œ' { "oe" } else { "OE" }, out),
            'ß' | 'ẞ' => {
                expand(if c == 'ß' { "ss" } else { "SS" }, out);
                // ß differs from "ss" at the secondary level.
                if let Some(l) = out.last_mut() {
                    l.s = 0x21;
                }
            }
            '\u{FFFD}' => out.push(simple(G_REPLACEMENT, compat, false)),
            // The Latin ligatures of Alphabetic Presentation Forms: their letters, compatibility.
            '\u{FB00}'..='\u{FB06}' => {
                let letters = ["ff", "fi", "fl", "ffi", "ffl", "st", "st"];
                expand(letters[(u - 0xFB00) as usize], out);
            }
            'ı' => out.push(latin('i', compat, 2)),
            'ł' | 'Ł' | 'ø' | 'Ø' | 'đ' | 'Đ' | 'ħ' | 'Ħ' | 'ŧ' | 'Ŧ' => {
                let (b, m) = match c.to_lowercase().next().unwrap_or(c) {
                    'ł' => ('l', 0x338),
                    'ø' => ('o', 0x338),
                    'đ' => ('d', 0x335),
                    'ħ' => ('h', 0x335),
                    _ => ('t', 0x335),
                };
                let b = if c.is_uppercase() {
                    b.to_ascii_uppercase()
                } else {
                    b
                };
                out.push(latin(b, compat, 0));
                out.push(mark(m));
            }
            _ if c.is_alphabetic() => {
                let lower = c.to_lowercase().next().unwrap_or(c);
                let mut ce = simple(G_OTHER | (lower as u32), compat, false);
                ce.upper = c.is_uppercase();
                ce.t = u8::from(compat) + if ce.upper { 2 } else { 0 };
                out.push(ce);
            }
            _ if c.is_numeric() => out.push(simple(G_DIGIT | 0x40000 | u, compat, false)),
            _ if c.is_whitespace() => out.push(simple(G_WS | 0x10, true, true)),
            _ if is_punct_other(u) => out.push(simple(G_PUNCT_OTHER | u, compat, true)),
            _ if (0x20A0..=0x20CF).contains(&u) || matches!(u, 0xA2..=0xA5) => {
                out.push(simple(G_CUR | u, compat, false));
            }
            _ => out.push(simple(G_SYM_OTHER | u, compat, false)),
        }
    }

    /// The collation elements of `s`, made one character at a time.
    fn elements<'a>(&'a self, s: &'a str) -> impl Iterator<Item = Ce> + 'a {
        Elements {
            c: self,
            chars: s.chars(),
            buf: Vec::new(),
            pos: 0,
            digits: 0,
        }
        .filter(move |ce| !(self.ignore_punctuation && ce.variable))
    }

    /// `compare(a, b)`: -1, 0 or 1. The strings are already `ToString`-converted. Each level
    /// walks both strings again through [`Collator::elements`], so the memory is constant
    /// whatever the length (the work is linear).
    pub(crate) fn compare(&self, a: &str, b: &str) -> i32 {
        let (x, y) = (|| self.elements(a), || self.elements(b));
        let flip = self.case_first == "upper";
        let ord = |o: std::cmp::Ordering| o as i32;
        let c = x()
            .filter(|c| c.p != 0)
            .map(|c| c.p)
            .cmp(y().filter(|c| c.p != 0).map(|c| c.p));
        if c.is_ne() || self.sensitivity == Sensitivity::Base {
            return ord(c);
        }
        if self.sensitivity != Sensitivity::Case {
            let c = x().map(|c| c.s).cmp(y().map(|c| c.s));
            if c.is_ne() || self.sensitivity == Sensitivity::Accent {
                return ord(c);
            }
        }
        if self.sensitivity == Sensitivity::Case {
            let case = |s| {
                let it = self.elements(s);
                it.filter(|c| c.p != 0).map(move |c| c.upper != flip)
            };
            return ord(case(a).cmp(case(b)));
        }
        let t = |c: Ce| if flip { c.t ^ 2 } else { c.t };
        ord(x().map(t).cmp(y().map(t)))
    }
}

/// The lazy [`Collator::elements`]: expansions of one character wait in `buf`, the digits of a
/// numeric run (`kn`) are read from `chars` as they are due.
struct Elements<'a> {
    c: &'a Collator,
    chars: std::str::Chars<'a>,
    buf: Vec<Ce>,
    pos: usize,
    /// Digits of the numeric run still to come.
    digits: usize,
}

impl Iterator for Elements<'_> {
    type Item = Ce;

    fn next(&mut self) -> Option<Ce> {
        loop {
            if let Some(ce) = self.buf.get(self.pos) {
                self.pos += 1;
                return Some(*ce);
            }
            if self.digits > 0 {
                self.digits -= 1;
                let d = self.chars.next()?;
                return Some(simple(
                    G_DIGIT | 0x20000 | (d as u32 - '0' as u32),
                    false,
                    false,
                ));
            }
            self.buf.clear();
            self.pos = 0;
            let rest = self.chars.as_str();
            let c = rest.chars().next()?;
            if self.c.numeric && c.is_ascii_digit() {
                // Leading zeros are dropped; the run's length comes first.
                let zeros = rest.bytes().take_while(|b| *b == b'0').count();
                let run = rest[zeros..]
                    .bytes()
                    .take_while(u8::is_ascii_digit)
                    .count();
                self.chars = rest[zeros..].chars();
                self.digits = run;
                self.buf
                    .push(simple(G_DIGIT | run.min(0xFFFF) as u32, false, false));
                continue;
            }
            self.chars.next();
            self.c.push_char(c, false, &mut self.buf);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intl::fixtures::{Tok, err_text, report, resolved_json, rows};

    #[test]
    fn collator_fixtures() {
        let all = rows(include_str!("fixtures/collator.tsv"));
        let mut bad = Vec::new();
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
                Collator::new(&loc.locales(), &o)
            };
            let got = match made {
                Err(e) => err_text(&e),
                Ok(c) if r[0] == "resolved" => resolved_json(&c.resolved()),
                Ok(c) => c
                    .compare(
                        &Tok::parse(&r[3]).to_js_string(),
                        &Tok::parse(&r[4]).to_js_string(),
                    )
                    .to_string(),
            };
            if got != r[5] {
                bad.push(format!(
                    "{} {} {} {} {} => {got} (want {})",
                    r[0], r[1], r[2], r[3], r[4], r[5]
                ));
            }
        }
        report("collator.tsv", total, &bad, 0);
    }
}
