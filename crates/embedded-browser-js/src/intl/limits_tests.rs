//! Page input must not make the native code allocate or spin in proportion to something it
//! should have bounded (hostile strings of a million characters, huge lists): peak allocation
//! (`crate::testalloc`) and time of the core's entry points on such inputs.

use std::time::{Duration, Instant};

use super::collator::Collator;
use super::list::ListFormat;
use super::locale;
use super::number::{NumberFormat, NumberInput};
use super::{OptionsSource, Result};
use crate::testalloc::peak;

/// No option set.
struct NoOpts;

impl OptionsSource for NoOpts {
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

/// `numeric: true`.
struct Numeric;

impl OptionsSource for Numeric {
    fn get_string(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn get_bool(&self, name: &str) -> Result<Option<bool>> {
        Ok((name == "numeric").then_some(true))
    }
    fn get_number(&self, _: &str) -> Result<Option<f64>> {
        Ok(None)
    }
}

/// Peak allocation bound for any of these calls (their inputs are made before measuring).
const BOUND: usize = 4 << 20;

/// Runs `f` up to three times until one run is under `limit`: the limits here only tell
/// linear from quadratic work (seconds against minutes), and a busy machine can stall one run
/// past them, but not every run.
fn within(limit: Duration, mut f: impl FnMut()) {
    let mut took = Vec::new();
    for _ in 0..3 {
        let t = Instant::now();
        f();
        if t.elapsed() < limit {
            return;
        }
        took.push(t.elapsed());
    }
    panic!("every run took over {limit:?}: {took:?}");
}

/// `f`'s result, asserting it finished in `limit` (in one of three runs) and held under
/// [`BOUND`] bytes in each.
fn bounded<R>(limit: Duration, f: impl Fn() -> R) -> R {
    let mut out = None;
    within(limit, || {
        let (r, bytes) = peak(&f);
        assert!(bytes < BOUND, "peak {bytes} bytes");
        out = Some(r);
    });
    out.unwrap()
}

const SECOND: Duration = Duration::from_secs(1);

fn nf() -> NumberFormat {
    NumberFormat::new(&[], &NoOpts).unwrap()
}

fn digits(s: &str) -> String {
    s.chars().filter(char::is_ascii_digit).collect()
}

#[test]
fn number_strings_over_the_digit_caps_read_as_f64() {
    let f = nf();
    let big = "1".repeat(1_000_000);
    let out = bounded(SECOND, || f.format(&NumberInput::String(big.clone())));
    assert_eq!(out, "\u{221e}");
    let out = bounded(SECOND, || f.format(&NumberInput::BigInt(big.clone())));
    assert_eq!(out, "\u{221e}");
    let parts = bounded(SECOND, || {
        f.format_to_parts(&NumberInput::String(big.clone()))
    });
    assert_eq!(parts.len(), 1);
    let range = bounded(SECOND, || {
        f.format_range(&NumberInput::String(big.clone()), &NumberInput::Number(2.0))
            .unwrap()
    });
    assert!(range.contains('2'), "{range}");
    for (s, want) in [
        ("1e100000", "\u{221e}"),
        ("-1e100000", "-\u{221e}"),
        ("1e-100000", "0"),
        ("1e1001", "\u{221e}"),
    ] {
        let out = bounded(SECOND, || f.format(&NumberInput::String(s.into())));
        assert_eq!(out, want, "{s}");
    }
    // 2001 significant digits: the f64 value.
    let long = format!("0.{}", "1".repeat(2001));
    assert_eq!(f.format(&NumberInput::String(long)), "0.111");
    // Zeros are not significant digits.
    let zeros = format!("{}5", "0".repeat(3000));
    assert_eq!(f.format(&NumberInput::String(zeros)), "5");
}

#[test]
fn number_strings_within_the_caps_stay_exact() {
    let f = nf();
    let s = "1".repeat(1000);
    let out = bounded(SECOND, || f.format(&NumberInput::String(s.clone())));
    assert_eq!(digits(&out), s);
    let out = f.format(&NumberInput::String("1e1000".into()));
    assert_eq!(digits(&out), format!("1{}", "0".repeat(1000)));
    assert_eq!(f.format(&NumberInput::String("0.1e-3".into())), "0");
    let out = f.format(&NumberInput::String("12345678901234567890.5".into()));
    assert_eq!(out, "12,345,678,901,234,567,890.5");
}

#[test]
fn radix_strings_convert_in_linear_time() {
    let f = nf();
    for prefix in ["0x", "0o", "0b"] {
        let s = format!("{prefix}{}", "1".repeat(30_000));
        let out = bounded(SECOND, || f.format(&NumberInput::String(s.clone())));
        assert_eq!(out, "\u{221e}", "{prefix}");
    }
    // 200 hex digits are 241 decimal digits, exact.
    let s = format!("0x{}", "f".repeat(200));
    let out = f.format(&NumberInput::String(s));
    assert_eq!(digits(&out).len(), 241);
    assert_eq!(f.format(&NumberInput::String("0xff".into())), "255");
    assert_eq!(f.format(&NumberInput::String("0b101".into())), "5");
    assert_eq!(f.format(&NumberInput::String("0o17".into())), "15");
    assert_eq!(f.format(&NumberInput::String("0xg".into())), "NaN");
}

#[test]
fn collation_runs_in_constant_memory() {
    let c = Collator::new(&[], &NoOpts).unwrap();
    let a = "a".repeat(1_000_000);
    let b = format!("{a}b");
    let limit = Duration::from_secs(20);
    assert_eq!(bounded(limit, || c.compare(&a, &b)), -1);
    assert_eq!(bounded(limit, || c.compare(&b, &a)), 1);
    assert_eq!(bounded(limit, || c.compare(&a, &a)), 0);
    // Compatibility decompositions and numeric runs also stream.
    let ligatures = "\u{fb01}".repeat(300_000);
    assert_eq!(bounded(limit, || c.compare(&ligatures, &ligatures)), 0);
    let o = Collator::new(&[], &Numeric).unwrap();
    let digits = "9".repeat(50_000);
    let more = format!("1{digits}");
    assert_eq!(bounded(limit, || o.compare(&digits, &more)), -1);
    assert_eq!(bounded(limit, || o.compare(&more, &more)), 0);
}

#[test]
fn list_format_builds_the_text_only() {
    let f = ListFormat::new(&[], &NoOpts).unwrap();
    let items: Vec<&str> = vec!["x"; 100_000];
    let out = bounded(SECOND, || f.format(&items));
    assert_eq!(out.len(), 300_002);
}

#[test]
fn language_tags_are_capped_and_checked_in_linear_time() {
    let long = format!("en-{}", "a".repeat(300));
    let e = locale::canonicalize(&long).unwrap_err();
    assert!(e.to_string().len() < 150, "{e}");
    // 20 000 distinct variants: rejected by the length cap before any duplicate check.
    let variants: String = (0..20_000).map(|i| format!("-v{i:05}x")).collect();
    let attrs: String = (0..20_000).map(|i| format!("-a{i:05}x")).collect();
    within(SECOND, || {
        assert!(locale::canonicalize(&format!("en{variants}")).is_err());
        assert!(locale::canonicalize(&format!("en-u{attrs}")).is_err());
    });
    // A tag of 255 characters is still looked at.
    let ok = format!("en-x-{}", ["abcdefgh"; 20].join("-"));
    assert!(ok.len() < 255);
    assert!(locale::canonicalize(&ok).is_ok());
}

#[test]
fn canonicalizing_many_locales_dedupes_in_linear_time() {
    let mut tags = Vec::new();
    for a in b'a'..=b'z' {
        for b in b'a'..=b'z' {
            for c in b'a'..=b'z' {
                tags.push(String::from_utf8(vec![a, b, c]).unwrap());
            }
        }
    }
    let n = locale::canonicalize_list(&tags).unwrap().len();
    tags.extend_from_within(..);
    within(SECOND, || {
        let out = locale::canonicalize_list(&tags).unwrap();
        assert_eq!(out.len(), n);
    });
}
