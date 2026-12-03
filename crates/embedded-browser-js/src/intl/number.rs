//! `Intl.NumberFormat` for English (ADR 0021): exact decimal arithmetic, the ECMA-402 2023 digit
//! options, standard/scientific/engineering/compact notation, currency, percent and unit styles,
//! `formatToParts`, `formatRange(ToParts)` and `resolvedOptions`. The number is kept as an exact
//! decimal (digits plus a power of ten) and rounded in decimal, as ICU does. Tables come from
//! `data` (flash); a formatter holds only its resolved options.

use super::data;
use super::locale::{self, DataLocale};
use super::{
    BoolOrStr, IntlError, OptionsSource, Part, ResolvedValue, Result, default_number, get_enum,
    get_string,
};
use std::cmp::Ordering;

// ---- exact decimals ----

/// Limits of exact string input (`Value::parse_string`): characters (after trimming), significant
/// digits and the absolute value of the exponent. A BigInt is exact up to `MAX_LEN` digits.
const MAX_LEN: usize = 4096;
const MAX_DIGITS: usize = 1000;
const MAX_EXP: i64 = 1000;

/// What the binding hands in: a JS number, a BigInt (decimal digits with an optional sign), or a
/// string (parsed as an exact StringNumericLiteral).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum NumberInput {
    Number(f64),
    BigInt(String),
    String(String),
}

/// A finite decimal: `digits` (most significant first, no leading and no trailing zeros; empty
/// for zero) times 10^`exp`. `neg` is kept for zero (`-0`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Dec {
    pub neg: bool,
    pub digits: Vec<u8>,
    pub exp: i32,
}

/// A number as ICU sees it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Value {
    Nan,
    /// Infinity; `true` is negative.
    Inf(bool),
    Fin(Dec),
}

impl Dec {
    fn zero(neg: bool) -> Dec {
        Dec {
            neg,
            digits: Vec::new(),
            exp: 0,
        }
    }

    fn from_digits(neg: bool, mut digits: Vec<u8>, mut exp: i32) -> Dec {
        let lead = digits.iter().take_while(|d| **d == 0).count();
        digits.drain(..lead);
        if digits.is_empty() {
            return Dec::zero(neg);
        }
        while digits.last() == Some(&0) {
            digits.pop();
            exp += 1;
        }
        Dec { neg, digits, exp }
    }

    pub(crate) fn is_zero(&self) -> bool {
        self.digits.is_empty()
    }

    /// floor(log10(|x|)); 0 for zero.
    fn mag(&self) -> i32 {
        if self.is_zero() {
            0
        } else {
            self.exp + self.digits.len() as i32 - 1
        }
    }

    fn shifted(&self, k: i32) -> Dec {
        let mut d = self.clone();
        if !d.is_zero() {
            d.exp += k;
        }
        d
    }
}

impl Value {
    pub(crate) fn from_f64(x: f64) -> Value {
        if x.is_nan() {
            return Value::Nan;
        }
        if x.is_infinite() {
            return Value::Inf(x < 0.0);
        }
        let neg = x.is_sign_negative();
        let s = format!("{:e}", x.abs());
        let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
        let e: i32 = e.parse().unwrap_or(0);
        let frac = m.split_once('.').map_or(0, |(_, f)| f.len() as i32);
        let digits = m.bytes().filter(|b| *b != b'.').map(|b| b - b'0').collect();
        Value::Fin(Dec::from_digits(neg, digits, e - frac))
    }

    pub(crate) fn from_input(i: &NumberInput) -> Value {
        match i {
            NumberInput::Number(x) => Value::from_f64(*x),
            NumberInput::BigInt(s) if s.len() > MAX_LEN => {
                Value::from_f64(s.parse::<f64>().unwrap_or(f64::NAN))
            }
            NumberInput::BigInt(s) => {
                let (neg, d) = match s.strip_prefix('-') {
                    Some(r) => (true, r),
                    None => (false, s.strip_prefix('+').unwrap_or(s)),
                };
                let digits = d.bytes().map(|b| b.wrapping_sub(b'0')).collect();
                Value::Fin(Dec::from_digits(neg, digits, 0))
            }
            NumberInput::String(s) => Value::parse_string(s),
        }
    }

    /// StringToNumber, but exact (ToIntlMathematicalValue) up to the caps below, `Number(s)`
    /// beyond them: a string of more than [`MAX_LEN`] characters (after trimming), more than
    /// [`MAX_DIGITS`] significant digits or an exponent past [`MAX_EXP`] has the value of the
    /// JS number, so that no input makes the work or the memory grow with its length.
    pub(crate) fn parse_string(s: &str) -> Value {
        let t = s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        if t.is_empty() {
            return Value::Fin(Dec::zero(false));
        }
        let (neg, body) = match t.as_bytes()[0] {
            b'-' => (true, &t[1..]),
            b'+' => (false, &t[1..]),
            _ => (false, t),
        };
        if body == "Infinity" {
            return Value::Inf(neg);
        }
        let radix = match body.get(..2) {
            Some("0x" | "0X") if t.len() == body.len() => 16,
            Some("0o" | "0O") if t.len() == body.len() => 8,
            Some("0b" | "0B") if t.len() == body.len() => 2,
            _ => 10,
        };
        if radix != 10 {
            return Value::parse_radix(&body[2..], radix);
        }
        let b = body.as_bytes();
        let int_len = b.iter().take_while(|c| c.is_ascii_digit()).count();
        let mut i = int_len;
        let mut frac_len = 0;
        if i < b.len() && b[i] == b'.' {
            i += 1;
            frac_len = b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
            i += frac_len;
        }
        if int_len + frac_len == 0 {
            return Value::Nan;
        }
        let mantissa_end = i;
        let mut exp: i64 = 0;
        if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
            i += 1;
            let eneg = i < b.len() && b[i] == b'-';
            if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
                i += 1;
            }
            let st = i;
            while i < b.len() && b[i].is_ascii_digit() {
                exp = (exp * 10 + i64::from(b[i] - b'0')).min(1 << 40);
                i += 1;
            }
            if st == i {
                return Value::Nan;
            }
            if eneg {
                exp = -exp;
            }
        }
        if i != b.len() {
            return Value::Nan;
        }
        let mantissa = &b[..mantissa_end];
        let lead = mantissa
            .iter()
            .filter(|c| **c != b'.')
            .take_while(|c| **c == b'0')
            .count();
        let sig = int_len + frac_len - lead;
        if t.len() > MAX_LEN || sig > MAX_DIGITS || exp.abs() > MAX_EXP {
            let x = body.parse::<f64>().unwrap_or(f64::NAN);
            return Value::from_f64(if neg { -x } else { x });
        }
        let digits = mantissa
            .iter()
            .filter(|c| **c != b'.')
            .map(|c| c - b'0')
            .collect();
        Value::Fin(Dec::from_digits(neg, digits, exp as i32 - frac_len as i32))
    }

    /// The digits after `0x`, `0o` or `0b`, exact up to [`MAX_DIGITS`] decimal digits (one
    /// pass over the input, the decimal digits least significant first), else the JS number.
    fn parse_radix(digits: &str, radix: u32) -> Value {
        if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
            return Value::Nan;
        }
        let as_f64 = || {
            let x = digits.chars().fold(0.0, |acc, c| {
                acc * f64::from(radix) + f64::from(c.to_digit(radix).unwrap_or(0))
            });
            Value::from_f64(x)
        };
        if digits.len() > MAX_LEN {
            return as_f64();
        }
        let mut acc: Vec<u8> = Vec::new();
        for c in digits.chars() {
            let mut carry = c.to_digit(radix).unwrap_or(0);
            for d in &mut acc {
                let v = u32::from(*d) * radix + carry;
                *d = (v % 10) as u8;
                carry = v / 10;
            }
            while carry > 0 {
                acc.push((carry % 10) as u8);
                carry /= 10;
            }
            if acc.len() > MAX_DIGITS {
                return as_f64();
            }
        }
        acc.reverse();
        Value::Fin(Dec::from_digits(false, acc, 0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Ceil,
    Floor,
    Expand,
    Trunc,
    HalfCeil,
    HalfFloor,
    HalfExpand,
    HalfTrunc,
    HalfEven,
}

const MODE_NAMES: [&str; 9] = [
    "ceil",
    "floor",
    "expand",
    "trunc",
    "halfCeil",
    "halfFloor",
    "halfExpand",
    "halfTrunc",
    "halfEven",
];
const MODES: [Mode; 9] = [
    Mode::Ceil,
    Mode::Floor,
    Mode::Expand,
    Mode::Trunc,
    Mode::HalfCeil,
    Mode::HalfFloor,
    Mode::HalfExpand,
    Mode::HalfTrunc,
    Mode::HalfEven,
];

impl Mode {
    fn name(self) -> &'static str {
        MODE_NAMES[MODES.iter().position(|m| *m == self).unwrap_or(6)]
    }
}

#[derive(PartialEq, PartialOrd, Clone, Copy)]
enum Rem {
    Zero,
    Less,
    Half,
    More,
}

fn mod_small(k: &[u8], m: u32) -> u32 {
    k.iter().fold(0, |r, d| (r * 10 + u32::from(*d)) % m)
}

fn add_small(k: &mut Vec<u8>, mut v: u32) {
    let mut i = k.len();
    while v > 0 {
        if i == 0 {
            k.insert(0, 0);
            i = 1;
        }
        i -= 1;
        let t = u32::from(k[i]) + v;
        k[i] = (t % 10) as u8;
        v = t / 10;
    }
}

fn sub_small(k: &mut [u8], mut v: u32) {
    let mut i = k.len();
    while v > 0 && i > 0 {
        i -= 1;
        let sub = v % 10;
        v /= 10;
        let cur = i32::from(k[i]) - sub as i32;
        if cur < 0 {
            k[i] = (cur + 10) as u8;
            v += 1;
        } else {
            k[i] = cur as u8;
        }
    }
}

/// Rounds `d` to a multiple of `inc` x 10^`pos` with `mode`.
fn round_to(d: &Dec, pos: i32, mode: Mode, inc: u32) -> Dec {
    if d.is_zero() {
        return d.clone();
    }
    let n = d.digits.len() as i32;
    let kept = d.exp + n - pos;
    if kept >= n && inc == 1 {
        return d.clone();
    }
    let (mut k, tail) = if kept >= n {
        let mut k = d.digits.clone();
        k.extend(std::iter::repeat_n(0, (kept - n) as usize));
        (k, Rem::Zero)
    } else {
        let (head, tail) = d.digits.split_at(kept.max(0) as usize);
        let t = if kept < 0 {
            Rem::Less
        } else {
            match tail[0].cmp(&5) {
                Ordering::Less => Rem::Less,
                Ordering::Equal if tail.len() == 1 => Rem::Half,
                _ => Rem::More,
            }
        };
        (head.to_vec(), t)
    };
    let r2 = mod_small(&k, 2 * inc);
    let r = r2 % inc;
    let qodd = r2 >= inc;
    let a = 2 * r;
    let rem = match tail {
        Rem::Zero if r == 0 => Rem::Zero,
        Rem::Zero => cmp_rem(a.cmp(&inc)),
        Rem::Less if a >= inc => Rem::More,
        Rem::Less => Rem::Less,
        Rem::Half => cmp_rem((a + 1).cmp(&inc)),
        Rem::More if a + 1 >= inc => Rem::More,
        Rem::More => Rem::Less,
    };
    let neg = d.neg;
    let up = match mode {
        Mode::Ceil => !neg && rem != Rem::Zero,
        Mode::Floor => neg && rem != Rem::Zero,
        Mode::Expand => rem != Rem::Zero,
        Mode::Trunc => false,
        Mode::HalfCeil => rem > Rem::Half || (rem == Rem::Half && !neg),
        Mode::HalfFloor => rem > Rem::Half || (rem == Rem::Half && neg),
        Mode::HalfExpand => rem >= Rem::Half,
        Mode::HalfTrunc => rem > Rem::Half,
        Mode::HalfEven => rem > Rem::Half || (rem == Rem::Half && qodd),
    };
    if up {
        add_small(&mut k, inc - r);
    } else {
        sub_small(&mut k, r);
    }
    Dec::from_digits(neg, k, pos)
}

fn cmp_rem(o: Ordering) -> Rem {
    match o {
        Ordering::Less => Rem::Less,
        Ordering::Equal => Rem::Half,
        Ordering::Greater => Rem::More,
    }
}

// ---- digit options (SetNumberFormatDigitOptions) ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoundType {
    Fraction,
    Significant,
    More,
    Less,
}

/// The resolved digit options, shared with `PluralRules`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DigitOptions {
    pub mnid: u8,
    pub mnfd: u8,
    pub mxfd: u8,
    pub mnsd: u8,
    pub mxsd: u8,
    rtype: RoundType,
    pub increment: u16,
    pub mode: Mode,
    /// `auto`, `morePrecision` or `lessPrecision` (the computed priority).
    priority: &'static str,
    pub strip: bool,
}

const INCREMENTS: [u16; 15] = [
    1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000, 2000, 2500, 5000,
];

/// A rounded number as digit strings: `int` (padded to the minimum integer digits), `frac`
/// (padded to the minimum fraction digits).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Rounded {
    pub int: String,
    pub frac: String,
    pub zero: bool,
    /// ICU's plural operands: exactly 1 with no visible fraction digits.
    pub is_one: bool,
}

impl DigitOptions {
    pub(crate) fn read(
        o: &dyn OptionsSource,
        mnfd_default: u8,
        mxfd_default: u8,
        compact: bool,
    ) -> Result<Self> {
        let mnid = default_number(
            o.get_number("minimumIntegerDigits")?,
            "minimumIntegerDigits",
            1.0,
            21.0,
            Some(1.0),
        )?
        .unwrap_or(1.0);
        let mnfd_v = o.get_number("minimumFractionDigits")?;
        let mxfd_v = o.get_number("maximumFractionDigits")?;
        let mnsd_v = o.get_number("minimumSignificantDigits")?;
        let mxsd_v = o.get_number("maximumSignificantDigits")?;
        let increment = default_number(
            o.get_number("roundingIncrement")?,
            "roundingIncrement",
            1.0,
            5000.0,
            Some(1.0),
        )?
        .unwrap_or(1.0) as u16;
        if !INCREMENTS.contains(&increment) {
            return Err(IntlError::range("roundingIncrement value is out of range."));
        }
        let mode = get_enum(o, "roundingMode", &MODE_NAMES)?
            .and_then(|m| MODE_NAMES.iter().position(|n| *n == m))
            .map_or(Mode::HalfExpand, |i| MODES[i]);
        let priority = get_enum(
            o,
            "roundingPriority",
            &["auto", "morePrecision", "lessPrecision"],
        )?
        .unwrap_or("auto");
        let strip = get_enum(o, "trailingZeroDisplay", &["auto", "stripIfInteger"])?
            == Some("stripIfInteger");

        let has_sd = mnsd_v.is_some() || mxsd_v.is_some();
        let has_fd = mnfd_v.is_some() || mxfd_v.is_some();
        let mut need_sd = true;
        let mut need_fd = true;
        if priority == "auto" {
            need_sd = has_sd;
            if need_sd || (!has_fd && compact) {
                need_fd = false;
            }
        }
        let (mut mnsd, mut mxsd, mut mnfd, mut mxfd) = (1.0, 21.0, 0.0, 0.0);
        if need_sd && has_sd {
            mnsd = default_number(mnsd_v, "minimumSignificantDigits", 1.0, 21.0, Some(1.0))?
                .unwrap_or(1.0);
            mxsd = default_number(mxsd_v, "maximumSignificantDigits", mnsd, 21.0, Some(21.0))?
                .unwrap_or(21.0);
        }
        if need_fd {
            if has_fd {
                let a = default_number(mnfd_v, "minimumFractionDigits", 0.0, 100.0, None)?;
                let b = default_number(mxfd_v, "maximumFractionDigits", 0.0, 100.0, None)?;
                match (a, b) {
                    (None, Some(b)) => {
                        mxfd = b;
                        mnfd = f64::from(mnfd_default).min(b);
                    }
                    (Some(a), None) => {
                        mnfd = a;
                        mxfd = f64::from(mxfd_default).max(a);
                    }
                    (Some(a), Some(b)) => {
                        if a > b {
                            return Err(IntlError::range(
                                "maximumFractionDigits value is out of range.",
                            ));
                        }
                        mnfd = a;
                        mxfd = b;
                    }
                    (None, None) => {}
                }
            } else {
                mnfd = f64::from(mnfd_default);
                mxfd = f64::from(mxfd_default);
            }
        }
        let (rtype, computed) = if !need_sd && !need_fd {
            mnfd = 0.0;
            mxfd = 0.0;
            mnsd = 1.0;
            mxsd = 2.0;
            (RoundType::More, "morePrecision")
        } else if priority == "morePrecision" {
            (RoundType::More, "morePrecision")
        } else if priority == "lessPrecision" {
            (RoundType::Less, "lessPrecision")
        } else if has_sd {
            (RoundType::Significant, "auto")
        } else {
            (RoundType::Fraction, "auto")
        };
        if increment != 1 {
            if rtype != RoundType::Fraction {
                return Err(IntlError::type_error(
                    "roundingIncrement requires fraction rounding",
                ));
            }
            if mxfd != mnfd {
                return Err(IntlError::range(
                    "maximumFractionDigits value is out of range.",
                ));
            }
        }
        Ok(DigitOptions {
            mnid: mnid as u8,
            mnfd: mnfd as u8,
            mxfd: mxfd as u8,
            mnsd: mnsd as u8,
            mxsd: mxsd as u8,
            rtype,
            increment,
            mode,
            priority: computed,
            strip,
        })
    }

    /// Digit options with the plain defaults, for the formatters that build a number format
    /// themselves.
    pub(crate) fn fixed(mnid: u8, mnfd: u8, mxfd: u8, mode: Mode) -> Self {
        DigitOptions {
            mnid,
            mnfd,
            mxfd,
            mnsd: 1,
            mxsd: 21,
            rtype: RoundType::Fraction,
            increment: 1,
            mode,
            priority: "auto",
            strip: false,
        }
    }

    /// The rounded decimal and the minimum number of fraction digits to show.
    fn round(&self, d: &Dec) -> (Dec, usize) {
        let e = d.mag();
        let pos_f = -i32::from(self.mxfd);
        let pos_s = e - i32::from(self.mxsd) + 1;
        // The minimum digits follow the rounding that was chosen (ties: the fraction one).
        let use_sig = match self.rtype {
            RoundType::Fraction => false,
            RoundType::Significant => true,
            RoundType::More => pos_s < pos_f,
            RoundType::Less => pos_s > pos_f,
        };
        let pos = if use_sig { pos_s } else { pos_f };
        let r = round_to(d, pos, self.mode, u32::from(self.increment));
        let mf = if use_sig {
            i32::from(self.mnsd) - 1 - r.mag()
        } else {
            i32::from(self.mnfd)
        };
        (r, mf.max(0) as usize)
    }

    fn digits(&self, r: &Dec, min_frac: usize) -> Rounded {
        let n = r.digits.len() as i32;
        let text = |ds: &[u8]| ds.iter().map(|d| char::from(b'0' + d)).collect::<String>();
        let (mut int, mut frac) = if r.is_zero() {
            ("0".to_owned(), String::new())
        } else if r.exp >= 0 {
            let mut s = text(&r.digits);
            s.extend(std::iter::repeat_n('0', r.exp as usize));
            (s, String::new())
        } else {
            let pt = n + r.exp;
            if pt <= 0 {
                let mut f = "0".repeat((-pt) as usize);
                f.push_str(&text(&r.digits));
                ("0".to_owned(), f)
            } else {
                (
                    text(&r.digits[..pt as usize]),
                    text(&r.digits[pt as usize..]),
                )
            }
        };
        if !(self.strip && frac.is_empty()) {
            while frac.len() < min_frac {
                frac.push('0');
            }
        }
        while int.len() < usize::from(self.mnid) {
            int.insert(0, '0');
        }
        let is_one = frac.is_empty() && int.trim_start_matches('0') == "1";
        Rounded {
            int,
            frac,
            zero: r.is_zero(),
            is_one,
        }
    }

    /// Rounds a finite decimal for display.
    pub(crate) fn format(&self, d: &Dec) -> Rounded {
        let (r, mf) = self.round(d);
        self.digits(&r, mf)
    }
}

// ---- options ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    Decimal,
    Percent,
    Currency,
    Unit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Notation {
    Standard,
    Scientific,
    Engineering,
    Compact,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SignDisplay {
    Auto,
    Never,
    Always,
    ExceptZero,
    Negative,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Grouping {
    Off,
    Auto,
    Always,
    Min2,
}

const CURRENCY_DISPLAYS: [&str; 4] = ["code", "symbol", "narrowSymbol", "name"];
const UNIT_DISPLAYS: [&str; 3] = ["short", "narrow", "long"];

/// `Intl.NumberFormat`.
#[derive(Debug, Clone)]
pub(crate) struct NumberFormat {
    locale: String,
    data: DataLocale,
    style: Style,
    currency: String,
    currency_display: &'static str,
    currency_sign: &'static str,
    unit: String,
    unit_display: &'static str,
    notation: Notation,
    compact_display: &'static str,
    sign_display: SignDisplay,
    grouping: Grouping,
    digits: DigitOptions,
}

fn type_sequence_ok(s: &str) -> bool {
    s.split('-')
        .all(|p| (3..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// A simple sanctioned unit, or `x-per-y` of two.
fn unit_well_formed(u: &str) -> bool {
    let simple = |s: &str| data::UNIT_NAMES.binary_search(&s).is_ok();
    simple(u)
        || u.split_once("-per-")
            .is_some_and(|(a, b)| simple(a) && simple(b))
}

pub(crate) fn lookup<'a, T>(
    base: &'a [(&'a str, T)],
    gb: &'a [(&'a str, T)],
    gb_on: bool,
    key: &str,
) -> Option<&'a T> {
    if gb_on && let Ok(i) = gb.binary_search_by_key(&key, |e| e.0) {
        return Some(&gb[i].1);
    }
    base.binary_search_by_key(&key, |e| e.0)
        .ok()
        .map(|i| &base[i].1)
}

type CurrencyRow = (
    &'static str,
    u8,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

fn currency_row(data_loc: DataLocale, code: &str) -> Option<&'static CurrencyRow> {
    if data_loc == DataLocale::EnGb
        && let Ok(i) = data::CURRENCIES_GB.binary_search_by_key(&code, |e| e.0)
    {
        return Some(&data::CURRENCIES_GB[i]);
    }
    data::CURRENCIES
        .binary_search_by_key(&code, |e| e.0)
        .ok()
        .map(|i| &data::CURRENCIES[i])
}

/// Fraction digits of a currency (ISO 4217; 2 for unknown codes).
pub(crate) fn currency_digits(code: &str) -> u8 {
    // Codes the table (Node's supported list) lacks but ISO 4217 gives other digits.
    match code {
        "CLF" | "UYW" => return 4,
        "UYI" => return 0,
        _ => {}
    }
    currency_row(DataLocale::En, code).map_or(2, |r| r.1)
}

impl NumberFormat {
    pub(crate) fn new(locales: &[String], o: &dyn OptionsSource) -> Result<Self> {
        let locales = locale::canonicalize_list(locales)?;
        let res = locale::resolve(&locales, &["nu"]);
        get_enum(o, "localeMatcher", &["lookup", "best fit"])?;
        if let Some(v) = get_string(o, "numberingSystem")?
            && !type_sequence_ok(&v)
        {
            return Err(IntlError::range(format!("Invalid numberingSystem : {v}")));
        }
        let kept: Vec<(&str, &str)> = res.keywords.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let locale = res.locale_with(&kept);

        let style = match get_enum(o, "style", &["decimal", "percent", "currency", "unit"])? {
            Some("percent") => Style::Percent,
            Some("currency") => Style::Currency,
            Some("unit") => Style::Unit,
            _ => Style::Decimal,
        };
        let currency = get_string(o, "currency")?;
        match &currency {
            None if style == Style::Currency => {
                return Err(IntlError::type_error(
                    "Currency code is required with currency style.",
                ));
            }
            Some(c) if !(c.len() == 3 && c.bytes().all(|b| b.is_ascii_alphabetic())) => {
                return Err(IntlError::range(format!("Invalid currency code : {c}")));
            }
            _ => {}
        }
        let currency_display =
            get_enum(o, "currencyDisplay", &CURRENCY_DISPLAYS)?.unwrap_or("symbol");
        let currency_sign =
            get_enum(o, "currencySign", &["standard", "accounting"])?.unwrap_or("standard");
        let unit = get_string(o, "unit")?;
        match &unit {
            None if style == Style::Unit => {
                return Err(IntlError::type_error("Unit is required with unit style."));
            }
            Some(u) if !unit_well_formed(u) => {
                return Err(IntlError::range(format!(
                    "Invalid unit argument for Intl.NumberFormat() '{u}'"
                )));
            }
            _ => {}
        }
        let unit_display = get_enum(o, "unitDisplay", &UNIT_DISPLAYS)?.unwrap_or("short");
        let notation = match get_enum(
            o,
            "notation",
            &["standard", "scientific", "engineering", "compact"],
        )? {
            Some("scientific") => Notation::Scientific,
            Some("engineering") => Notation::Engineering,
            Some("compact") => Notation::Compact,
            _ => Notation::Standard,
        };
        let cur = currency
            .as_deref()
            .map(str::to_ascii_uppercase)
            .unwrap_or_default();
        let (mnfd_default, mxfd_default) = match style {
            Style::Currency if notation == Notation::Standard => {
                let d = currency_digits(&cur);
                (d, d)
            }
            Style::Percent => (0, 0),
            _ => (0, 3),
        };
        let digits =
            DigitOptions::read(o, mnfd_default, mxfd_default, notation == Notation::Compact)?;
        let compact_display = get_enum(o, "compactDisplay", &["short", "long"])?.unwrap_or("short");
        let default_grouping = if notation == Notation::Compact {
            Grouping::Min2
        } else {
            Grouping::Auto
        };
        let grouping = match o.get_bool_or_string("useGrouping")? {
            None => default_grouping,
            Some(BoolOrStr::Bool(true)) => Grouping::Always,
            Some(BoolOrStr::Bool(false)) => Grouping::Off,
            Some(BoolOrStr::Str(s)) => match s.as_str() {
                "min2" => Grouping::Min2,
                "auto" => Grouping::Auto,
                "always" => Grouping::Always,
                "true" | "false" => default_grouping,
                _ => {
                    return Err(IntlError::range(format!(
                        "Value {s} out of range for Intl.NumberFormat options property useGrouping"
                    )));
                }
            },
        };
        let sign_display = match get_enum(
            o,
            "signDisplay",
            &["auto", "never", "always", "exceptZero", "negative"],
        )? {
            Some("never") => SignDisplay::Never,
            Some("always") => SignDisplay::Always,
            Some("exceptZero") => SignDisplay::ExceptZero,
            Some("negative") => SignDisplay::Negative,
            _ => SignDisplay::Auto,
        };
        Ok(NumberFormat {
            locale,
            data: res.data,
            style,
            currency: cur,
            currency_display,
            currency_sign,
            unit: unit.unwrap_or_default(),
            unit_display,
            notation,
            compact_display,
            sign_display,
            grouping,
            digits,
        })
    }

    /// A plain decimal format with explicit digits and no grouping option changes: for
    /// `RelativeTimeFormat`, `DurationFormat` and friends.
    pub(crate) fn plain(
        data: DataLocale,
        locale: &str,
        digits: DigitOptions,
        grouping: bool,
    ) -> Self {
        NumberFormat {
            locale: locale.to_owned(),
            data,
            style: Style::Decimal,
            currency: String::new(),
            currency_display: "symbol",
            currency_sign: "standard",
            unit: String::new(),
            unit_display: "short",
            notation: Notation::Standard,
            compact_display: "short",
            sign_display: SignDisplay::Auto,
            grouping: if grouping {
                Grouping::Auto
            } else {
                Grouping::Off
            },
            digits,
        }
    }

    /// A `style: "unit"` format with explicit digits (`DurationFormat`).
    pub(crate) fn for_unit(
        data: DataLocale,
        unit: &str,
        unit_display: &str,
        digits: DigitOptions,
    ) -> Self {
        let mut f = Self::plain(data, "en", digits, true);
        f.style = Style::Unit;
        f.unit = unit.to_owned();
        f.unit_display = UNIT_DISPLAYS
            .iter()
            .find(|d| **d == unit_display)
            .copied()
            .unwrap_or("short");
        f
    }

    pub(crate) fn resolved(&self) -> Vec<(&'static str, ResolvedValue)> {
        let mut v: Vec<(&'static str, ResolvedValue)> = vec![
            ("locale", ResolvedValue::s(&self.locale)),
            ("numberingSystem", ResolvedValue::s("latn")),
            (
                "style",
                ResolvedValue::s(match self.style {
                    Style::Decimal => "decimal",
                    Style::Percent => "percent",
                    Style::Currency => "currency",
                    Style::Unit => "unit",
                }),
            ),
        ];
        if self.style == Style::Currency {
            v.push(("currency", ResolvedValue::s(&self.currency)));
            v.push(("currencyDisplay", ResolvedValue::s(self.currency_display)));
            v.push(("currencySign", ResolvedValue::s(self.currency_sign)));
        }
        if self.style == Style::Unit {
            v.push(("unit", ResolvedValue::s(&self.unit)));
            v.push(("unitDisplay", ResolvedValue::s(self.unit_display)));
        }
        v.extend(self.digits.resolved());
        v.push((
            "useGrouping",
            match self.grouping {
                Grouping::Off => ResolvedValue::Bool(false),
                Grouping::Auto => ResolvedValue::s("auto"),
                Grouping::Always => ResolvedValue::s("always"),
                Grouping::Min2 => ResolvedValue::s("min2"),
            },
        ));
        v.push((
            "notation",
            ResolvedValue::s(match self.notation {
                Notation::Standard => "standard",
                Notation::Scientific => "scientific",
                Notation::Engineering => "engineering",
                Notation::Compact => "compact",
            }),
        ));
        if self.notation == Notation::Compact {
            v.push(("compactDisplay", ResolvedValue::s(self.compact_display)));
        }
        v.push((
            "signDisplay",
            ResolvedValue::s(match self.sign_display {
                SignDisplay::Auto => "auto",
                SignDisplay::Never => "never",
                SignDisplay::Always => "always",
                SignDisplay::ExceptZero => "exceptZero",
                SignDisplay::Negative => "negative",
            }),
        ));
        v.extend(self.digits.resolved_tail());
        v
    }
}

impl DigitOptions {
    /// `minimumIntegerDigits` .. `maximumSignificantDigits` of `resolvedOptions`.
    pub(crate) fn resolved(&self) -> Vec<(&'static str, ResolvedValue)> {
        let mut v = vec![(
            "minimumIntegerDigits",
            ResolvedValue::Int(i64::from(self.mnid)),
        )];
        if self.rtype != RoundType::Significant {
            v.push((
                "minimumFractionDigits",
                ResolvedValue::Int(i64::from(self.mnfd)),
            ));
            v.push((
                "maximumFractionDigits",
                ResolvedValue::Int(i64::from(self.mxfd)),
            ));
        }
        if self.rtype != RoundType::Fraction {
            v.push((
                "minimumSignificantDigits",
                ResolvedValue::Int(i64::from(self.mnsd)),
            ));
            v.push((
                "maximumSignificantDigits",
                ResolvedValue::Int(i64::from(self.mxsd)),
            ));
        }
        v
    }

    /// `roundingIncrement` .. `trailingZeroDisplay`.
    pub(crate) fn resolved_tail(&self) -> Vec<(&'static str, ResolvedValue)> {
        vec![
            (
                "roundingIncrement",
                ResolvedValue::Int(i64::from(self.increment)),
            ),
            ("roundingMode", ResolvedValue::s(self.mode.name())),
            ("roundingPriority", ResolvedValue::s(self.priority)),
            (
                "trailingZeroDisplay",
                ResolvedValue::s(if self.strip { "stripIfInteger" } else { "auto" }),
            ),
        ]
    }
}

// ---- formatting ----

/// The pieces of one formatted number, from the outside in: `outer` (unit and currency-name
/// patterns), `mid` (sign, currency symbol, percent sign), `inner` (compact word, exponent).
/// Range formatting collapses equal layers.
#[derive(Debug, Clone, Default)]
struct Layers {
    outer_pre: Vec<Part>,
    mid_pre: Vec<Part>,
    body: Vec<Part>,
    inner: Vec<Part>,
    mid_post: Vec<Part>,
    outer_post: Vec<Part>,
}

impl Layers {
    fn all(&self) -> Vec<Part> {
        let mut v = Vec::new();
        for l in [
            &self.outer_pre,
            &self.mid_pre,
            &self.body,
            &self.inner,
            &self.mid_post,
            &self.outer_post,
        ] {
            v.extend(l.iter().cloned());
        }
        v
    }
}

fn text(parts: &[Part]) -> String {
    parts.iter().map(|p| p.value.as_str()).collect()
}

fn same(a: &[Part], b: &[Part]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.kind == y.kind && x.value == y.value)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sign {
    None,
    Minus,
    Plus,
}

/// The scaled, rounded number.
struct Num {
    r: Rounded,
    /// Scientific exponent.
    exponent: Option<i32>,
    /// Compact tier 1..=4 (K, M, B, T).
    compact: usize,
    /// The plural category is `one` (ICU takes it from the unscaled number for exponents).
    one: bool,
}

/// The characters ICU's currency spacing treats as symbols or separators (`[[:S:][:Z:]]`).
fn is_symbol_or_space(c: char) -> bool {
    c.is_whitespace()
        || matches!(c, '$' | '+' | '<' | '=' | '>' | '^' | '`' | '|' | '~' | '\u{a2}'..='\u{a9}' | '\u{ac}' | '\u{ae}'..='\u{b1}' | '\u{b4}' | '\u{b8}' | '\u{d7}' | '\u{f7}' | '\u{20a0}'..='\u{20cf}' | '\u{60b}' | '\u{9f2}' | '\u{9f3}' | '\u{e3f}' | '\u{17db}' | '\u{fdfc}' | '\u{fe69}' | '\u{ff04}' | '\u{ffe0}' | '\u{ffe1}' | '\u{ffe5}' | '\u{ffe6}')
}

fn tier_for(m: i32) -> i32 {
    if m < 3 { 0 } else { (m / 3 * 3).min(12) }
}

impl NumberFormat {
    fn gb(&self) -> bool {
        self.data == DataLocale::EnGb
    }

    fn sign(&self, neg: bool, zero: bool, nan: bool) -> Sign {
        match self.sign_display {
            SignDisplay::Auto => {
                if neg {
                    Sign::Minus
                } else {
                    Sign::None
                }
            }
            SignDisplay::Never => Sign::None,
            SignDisplay::Always => {
                if neg {
                    Sign::Minus
                } else {
                    Sign::Plus
                }
            }
            SignDisplay::ExceptZero => {
                if zero || nan {
                    Sign::None
                } else if neg {
                    Sign::Minus
                } else {
                    Sign::Plus
                }
            }
            SignDisplay::Negative => {
                if neg && !zero {
                    Sign::Minus
                } else {
                    Sign::None
                }
            }
        }
    }

    fn number(&self, d: &Dec) -> Num {
        let d = if self.style == Style::Percent {
            d.shifted(2)
        } else {
            d.clone()
        };
        let mut exponent = None;
        let mut compact = 0;
        let r = match self.notation {
            Notation::Standard => self.digits.format(&d),
            Notation::Scientific | Notation::Engineering => {
                let interval = if self.notation == Notation::Scientific {
                    1
                } else {
                    3
                };
                let mut e = if d.is_zero() {
                    0
                } else {
                    d.mag().div_euclid(interval) * interval
                };
                let (mut r, mut mf) = self.digits.round(&d.shifted(-e));
                if !d.is_zero() && r.mag() >= interval {
                    e += interval;
                    (r, mf) = self.digits.round(&d.shifted(-e));
                }
                exponent = Some(e);
                self.digits.digits(&r, mf)
            }
            Notation::Compact => {
                let mut t = if d.is_zero() { 0 } else { tier_for(d.mag()) };
                let (mut r, mut mf) = self.digits.round(&d.shifted(-t));
                if !d.is_zero() && t < 12 && r.mag() >= 3 {
                    t += 3;
                    (r, mf) = self.digits.round(&d.shifted(-t));
                }
                compact = (t / 3) as usize;
                self.digits.digits(&r, mf)
            }
        };
        let one = if exponent.is_some() {
            self.digits.format(&d).is_one
        } else {
            r.is_one
        };
        Num {
            r,
            exponent,
            compact,
            one,
        }
    }

    /// The integer digits with their group separators; `flat` makes one part of them (for the
    /// text of `format`, which does not need the pieces).
    fn integer_parts(&self, int: &str, flat: bool) -> Vec<Part> {
        let n = int.len();
        let min = match self.grouping {
            Grouping::Off => usize::MAX,
            Grouping::Auto | Grouping::Always => 4,
            Grouping::Min2 => 5,
        };
        if n < min {
            return vec![Part::new("integer", int)];
        }
        let first = if n.is_multiple_of(3) { 3 } else { n % 3 };
        if flat {
            let mut text = String::with_capacity(n + n / 3 * data::NUM_GROUP.len());
            text.push_str(&int[..first]);
            for i in (first..n).step_by(3) {
                text.push_str(data::NUM_GROUP);
                text.push_str(&int[i..i + 3]);
            }
            return vec![Part::new("integer", text)];
        }
        let mut out = Vec::new();
        out.push(Part::new("integer", &int[..first]));
        let mut i = first;
        while i < n {
            out.push(Part::new("group", data::NUM_GROUP));
            out.push(Part::new("integer", &int[i..i + 3]));
            i += 3;
        }
        out
    }

    /// Splits a `{0}` pattern around the number into literal and `kind` parts.
    fn pattern(pat: &str, kind: &'static str) -> (Vec<Part>, Vec<Part>) {
        let (pre, post) = pat.split_once("{0}").unwrap_or(("", ""));
        let mut a = Vec::new();
        let t = pre.trim_end_matches(char::is_whitespace);
        if !t.is_empty() {
            a.push(Part::new(kind, t));
        }
        if t.len() != pre.len() {
            a.push(Part::new("literal", &pre[t.len()..]));
        }
        let mut b = Vec::new();
        let t = post.trim_start_matches(char::is_whitespace);
        if t.len() != post.len() {
            b.push(Part::new("literal", &post[..post.len() - t.len()]));
        }
        if !t.is_empty() {
            b.push(Part::new(kind, t));
        }
        (a, b)
    }

    fn unit_pattern(&self, one: bool) -> String {
        let di = UNIT_DISPLAYS
            .iter()
            .position(|d| *d == self.unit_display)
            .unwrap_or(0);
        let idx = di * 2 + usize::from(!one);
        let gb = self.gb();
        let u = self.unit.as_str();
        let simple = |name: &str| {
            lookup(data::UNITS, data::UNITS_GB, gb, name)
                .map_or_else(|| "{0}".to_owned(), |p| p[idx].to_owned())
        };
        let Some((num, den)) = u.split_once("-per-") else {
            return simple(u);
        };
        if let Some(p) = lookup(data::UNIT_COMPOUND, data::UNIT_COMPOUND_GB, gb, u) {
            return p[idx].to_owned();
        }
        let num_pat = simple(num);
        if di != 2 && data::UNIT_PER_IGNORED.contains(&num) {
            return num_pat;
        }
        match lookup(data::UNIT_PER, data::UNIT_PER_GB, gb, den) {
            Some(p) => p[di].replace("{0}", &num_pat),
            None => num_pat,
        }
    }

    fn layers(&self, v: &Value, flat: bool) -> Layers {
        let mut l = Layers::default();
        let (neg, zero, nan, num) = match v {
            Value::Nan => (false, false, true, None),
            Value::Inf(n) => (*n, false, false, None),
            Value::Fin(d) => {
                let n = self.number(d);
                (d.neg, n.r.zero, false, Some(n))
            }
        };
        let sign = self.sign(neg, zero, nan);
        let is_one = num.as_ref().is_some_and(|n| n.one);
        match (&num, v) {
            (Some(n), _) => {
                l.body = self.integer_parts(&n.r.int, flat);
                if !n.r.frac.is_empty() {
                    l.body.push(Part::new("decimal", data::NUM_DECIMAL));
                    l.body.push(Part::new("fraction", &n.r.frac));
                }
                if let Some(e) = n.exponent {
                    l.inner
                        .push(Part::new("exponentSeparator", data::NUM_EXPONENT));
                    if e < 0 {
                        l.inner
                            .push(Part::new("exponentMinusSign", data::NUM_MINUS));
                    }
                    l.inner
                        .push(Part::new("exponentInteger", e.unsigned_abs().to_string()));
                }
                if n.compact > 0 {
                    // ICU has no long compact pattern next to a currency symbol.
                    let long = self.compact_display == "long"
                        && (self.style != Style::Currency || self.currency_display == "name");
                    let tbl = if self.gb() {
                        &data::COMPACT_GB
                    } else {
                        &data::COMPACT
                    };
                    let word = tbl[usize::from(long)][n.compact - 1];
                    if long {
                        l.inner.push(Part::new("literal", data::COMPACT_LONG_SEP));
                    }
                    l.inner.push(Part::new("compact", word));
                }
            }
            (None, Value::Nan) => l.body.push(Part::new("nan", data::NUM_NAN)),
            (None, _) => l.body.push(Part::new("infinity", data::NUM_INFINITY)),
        }
        let sign_part = match sign {
            Sign::None => None,
            Sign::Minus => Some(Part::new("minusSign", data::NUM_MINUS)),
            Sign::Plus => Some(Part::new("plusSign", data::NUM_PLUS)),
        };
        let digit_follows = l.body.first().is_some_and(|p| p.kind == "integer");
        match self.style {
            Style::Decimal => l.mid_pre.extend(sign_part),
            Style::Percent => {
                l.mid_pre.extend(sign_part);
                l.mid_post.push(Part::new("percentSign", data::NUM_PERCENT));
            }
            Style::Unit => {
                l.mid_pre.extend(sign_part);
                let (a, b) = Self::pattern(&self.unit_pattern(is_one), "unit");
                l.outer_pre = a;
                l.outer_post = b;
            }
            Style::Currency => {
                let row = currency_row(self.data, &self.currency);
                if self.currency_display == "name" {
                    l.mid_pre.extend(sign_part);
                    let name =
                        row.map_or(self.currency.as_str(), |r| if is_one { r.4 } else { r.5 });
                    l.outer_post
                        .push(Part::new("literal", data::NUM_CURRENCY_NAME_SPACE));
                    l.outer_post.push(Part::new("currency", name));
                } else {
                    let code = self.currency.as_str();
                    let sym = match (self.currency_display, row) {
                        (d, None) if code == "XXX" && d != "code" => "\u{a4}",
                        ("code", _) | (_, None) => code,
                        ("narrowSymbol", Some(r)) => [r.3, r.2, code]
                            .into_iter()
                            .find(|s| !s.is_empty())
                            .unwrap_or(code),
                        (_, Some(r)) => {
                            if r.2.is_empty() {
                                code
                            } else {
                                r.2
                            }
                        }
                    };
                    let paren = self.currency_sign == "accounting" && sign == Sign::Minus;
                    if paren {
                        l.mid_pre
                            .push(Part::new("literal", data::NUM_ACCOUNTING_OPEN));
                        l.mid_post
                            .push(Part::new("literal", data::NUM_ACCOUNTING_CLOSE));
                    } else {
                        l.mid_pre.extend(sign_part);
                    }
                    l.mid_pre.push(Part::new("currency", sym));
                    if digit_follows && sym.chars().last().is_some_and(|c| !is_symbol_or_space(c)) {
                        l.mid_pre
                            .push(Part::new("literal", data::NUM_CURRENCY_SPACE));
                    }
                }
            }
        }
        l
    }

    fn parts_of(&self, v: &Value, flat: bool) -> Vec<Part> {
        self.layers(v, flat).all()
    }

    pub(crate) fn format(&self, x: &NumberInput) -> String {
        text(&self.parts_of(&Value::from_input(x), true))
    }

    pub(crate) fn format_to_parts(&self, x: &NumberInput) -> Vec<Part> {
        self.parts_of(&Value::from_input(x), false)
    }

    fn range_parts(&self, x: &NumberInput, y: &NumberInput) -> Result<Vec<Part>> {
        let (vx, vy) = (Value::from_input(x), Value::from_input(y));
        if vx == Value::Nan || vy == Value::Nan {
            return Err(IntlError::range("Invalid number value: NaN in formatRange"));
        }
        let (l1, l2) = (self.layers(&vx, false), self.layers(&vy, false));
        let tag = |mut v: Vec<Part>, s: &'static str| {
            for p in &mut v {
                p.source = Some(s);
            }
            v
        };
        let a1 = l1.all();
        if text(&a1) == text(&l2.all()) {
            let mut out = vec![Part::new("approximatelySign", data::NUM_APPROX)];
            out.extend(a1);
            return Ok(tag(out, "shared"));
        }
        let outer_eq = same(&l1.outer_pre, &l2.outer_pre) && same(&l1.outer_post, &l2.outer_post);
        let mid_eq = outer_eq && same(&l1.mid_pre, &l2.mid_pre) && same(&l1.mid_post, &l2.mid_post);
        let mid_cp: usize = l1
            .mid_pre
            .iter()
            .chain(&l1.mid_post)
            .map(|p| p.value.chars().count())
            .sum();
        let cm = mid_eq && mid_cp > 1;
        let co = outer_eq;
        let ci = cm && same(&l1.inner, &l2.inner);
        let space = (!ci && !l1.inner.is_empty())
            || (!cm && (!l1.mid_pre.is_empty() || !l1.mid_post.is_empty()))
            || (!co && (!l1.outer_pre.is_empty() || !l1.outer_post.is_empty()));
        let side = |l: &Layers| {
            let mut v = Vec::new();
            if !co {
                v.extend(l.outer_pre.iter().cloned());
            }
            if !cm {
                v.extend(l.mid_pre.iter().cloned());
            }
            v.extend(l.body.iter().cloned());
            if !ci {
                v.extend(l.inner.iter().cloned());
            }
            if !cm {
                v.extend(l.mid_post.iter().cloned());
            }
            if !co {
                v.extend(l.outer_post.iter().cloned());
            }
            v
        };
        let mut out = Vec::new();
        if co {
            out.extend(tag(l1.outer_pre.clone(), "shared"));
        }
        if cm {
            out.extend(tag(l1.mid_pre.clone(), "shared"));
        }
        out.extend(tag(side(&l1), "startRange"));
        out.push(Part {
            source: Some("shared"),
            ..Part::new(
                "literal",
                if space {
                    format!(" {} ", data::NUM_RANGE_SEP)
                } else {
                    data::NUM_RANGE_SEP.to_owned()
                },
            )
        });
        out.extend(tag(side(&l2), "endRange"));
        if ci {
            out.extend(tag(l1.inner.clone(), "shared"));
        }
        if cm {
            out.extend(tag(l1.mid_post.clone(), "shared"));
        }
        if co {
            out.extend(tag(l1.outer_post.clone(), "shared"));
        }
        Ok(out)
    }

    pub(crate) fn format_range(&self, x: &NumberInput, y: &NumberInput) -> Result<String> {
        Ok(text(&self.range_parts(x, y)?))
    }

    pub(crate) fn format_range_to_parts(
        &self,
        x: &NumberInput,
        y: &NumberInput,
    ) -> Result<Vec<Part>> {
        self.range_parts(x, y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intl::fixtures::{Tok, err_text, parts_json, report, resolved_json, rows};

    fn input(t: &Tok) -> NumberInput {
        match t {
            Tok::Num(n) => NumberInput::Number(*n),
            Tok::Big(s) => NumberInput::BigInt(s.clone()),
            Tok::Str(s) => NumberInput::String(s.clone()),
            Tok::Null => NumberInput::Number(0.0),
            Tok::Bool(b) => NumberInput::Number(f64::from(u8::from(*b))),
            _ => NumberInput::Number(f64::NAN),
        }
    }

    fn make(loc: &Tok, o: &Tok) -> Result<NumberFormat> {
        if *o == Tok::Null {
            return Err(IntlError::type_error("options is null"));
        }
        NumberFormat::new(&loc.locales(), o)
    }

    fn fmt(opts: &str, x: f64) -> String {
        let nf = NumberFormat::new(&["en".to_owned()], &Tok::parse(opts)).unwrap();
        nf.format(&NumberInput::Number(x))
    }

    #[test]
    fn spec_hard_requirements() {
        assert_eq!(
            fmt(
                r#"{"style":"unit","unit":"bit","unitDisplay":"long","notation":"scientific"}"#,
                1e4
            ),
            "1E4 bits"
        );
        assert_eq!(
            fmt(
                r#"{"notation":"compact","minimumSignificantDigits":3,"maximumSignificantDigits":3,"minimumFractionDigits":2,"maximumFractionDigits":2,"roundingPriority":"morePrecision"}"#,
                1e8
            ),
            "100.00M"
        );
    }

    #[test]
    fn exact_decimal_rounding() {
        assert_eq!(fmt("{}", 1.005), "1.005");
        assert_eq!(fmt(r#"{"maximumFractionDigits":2}"#, 1.005), "1.01");
        assert_eq!(fmt("{}", 1234567.891), "1,234,567.891");
        assert_eq!(fmt("{}", -0.0), "-0");
        assert_eq!(fmt("{}", 1e21), "1,000,000,000,000,000,000,000");
    }

    #[test]
    fn string_inputs() {
        let nf = NumberFormat::new(&[], &Tok::Undef).unwrap();
        let f = |s: &str| nf.format(&NumberInput::String(s.to_owned()));
        assert_eq!(f(" 12 "), "12");
        assert_eq!(f("0x10"), "16");
        assert_eq!(f("1e3"), "1,000");
        assert_eq!(f("1.00"), "1");
        assert_eq!(f("abc"), "NaN");
        assert_eq!(f(""), "0");
        assert_eq!(f("-Infinity"), "-∞");
        assert_eq!(
            f("123456789012345678901234567890.123456789"),
            "123,456,789,012,345,678,901,234,567,890.123"
        );
    }

    #[test]
    fn number_fixtures() {
        let all = rows(include_str!("fixtures/number.tsv"));
        let mut bad = Vec::new();
        let mut total = 0;
        let mut deviations = 0;
        for r in &all {
            let (loc, o) = (Tok::parse(&r[1]), Tok::parse(&r[2]));
            if r[0] == "resolved" && loc == Tok::Undef {
                continue; // the default locale is the binding's (Node: de-DE)
            }
            total += 1;
            // Locales without data (ADR 0021): Node formats these with de, fr, en-AU data or
            // Arabic digits, we fall back to en.
            let unsupported = loc
                .locales()
                .first()
                .is_none_or(|t| !t.starts_with("en") || t == "en-AU" || t.contains("nu-arab"))
                || r[2].contains(r#""numberingSystem":"arab""#);
            let x = Tok::parse(&r[3]);
            let got = match make(&loc, &o) {
                Err(e) => err_text(&e),
                Ok(nf) => match r[0].as_str() {
                    "format" => nf.format(&input(&x)),
                    "parts" => parts_json(&nf.format_to_parts(&input(&x))),
                    "resolved" => resolved_json(&nf.resolved()),
                    k => {
                        let y = Tok::parse(&r[4]);
                        let r = if x == Tok::Undef || y == Tok::Undef {
                            Err(IntlError::type_error("undefined"))
                        } else if k == "range" {
                            nf.format_range(&input(&x), &input(&y))
                        } else {
                            nf.format_range_to_parts(&input(&x), &input(&y))
                                .map(|p| parts_json(&p))
                        };
                        r.unwrap_or_else(|e| err_text(&e))
                    }
                },
            };
            if got != r[5] && unsupported {
                deviations += 1;
            } else if got != r[5] {
                bad.push(format!(
                    "{} {} {} {} {} => {got} (want {})",
                    r[0], r[1], r[2], r[3], r[4], r[5]
                ));
            }
        }
        eprintln!("number.tsv: {deviations} rows differ for locales without data (documented)");
        assert_eq!(deviations, 18, "update the documented deviation count");
        report("number.tsv", total, &bad, 0);
    }
}
