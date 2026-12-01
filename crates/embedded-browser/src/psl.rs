//! Public suffix lookup over a compact table generated from the Public Suffix List
//! (`scripts/psl-gen.py`, data in `psl_data.rs`): ICANN and PRIVATE rules, with wildcards
//! (`*.ck`) and exceptions (`!www.ck`), about 68 KB of flash (67,108 bytes of table).
//!
//! Table format: a trie of labels, rightmost label first, with identical subtrees stored
//! once. A node is a varint entry count, then its entries; a child is addressed by its
//! absolute offset (varint). An entry is:
//! - byte 0: bits 0-5 label length, bit 6 "a rule ends here", bit 7 "has children";
//!   if both flags are clear, one flag byte follows the label (bit 0 `*.label` rule, bit 1
//!   `!label` exception, bit 2 children, bit 3 rule);
//! - the label, packed 6 bits per character (`a-z`, `0-9`, `-`; IDN labels are punycode);
//! - the child node's offset as a varint, if it has children.

use crate::psl_data::{ROOT, TABLE};

struct Entry<'a> {
    len: usize,
    label: &'a [u8],
    rule: bool,
    wildcard: bool,
    exception: bool,
    child: Option<usize>,
}

fn varint(at: &mut usize) -> usize {
    let mut v = 0;
    let mut shift = 0;
    loop {
        let b = TABLE[*at];
        *at += 1;
        v |= usize::from(b & 0x7F) << shift;
        if b & 0x80 == 0 {
            return v;
        }
        shift += 7;
    }
}

fn code(c: u8) -> Option<u8> {
    match c {
        b'a'..=b'z' => Some(c - b'a'),
        b'0'..=b'9' => Some(c - b'0' + 26),
        b'-' => Some(36),
        _ => None,
    }
}

/// Whether the packed label equals the ASCII `label`.
fn same(e: &Entry, label: &str) -> bool {
    label.len() == e.len
        && label.bytes().enumerate().all(|(i, c)| {
            let (byte, off) = (6 * i / 8, 6 * i % 8);
            let two =
                u16::from(e.label[byte]) << 8 | e.label.get(byte + 1).copied().map_or(0, u16::from);
            code(c) == Some((two >> (10 - off) & 63) as u8)
        })
}

/// The child of `node` named `label`.
fn find<'a>(node: usize, label: &str) -> Option<Entry<'a>> {
    let mut at = node;
    for _ in 0..varint(&mut at) {
        let b = TABLE[at];
        at += 1;
        let len = usize::from(b & 63);
        let packed = (len * 6).div_ceil(8);
        let label_bytes = &TABLE[at..at + packed];
        at += packed;
        let (rule, kids, wildcard, exception) = if b & 0xC0 == 0 {
            let f = TABLE[at];
            at += 1;
            (f & 8 != 0, f & 4 != 0, f & 1 != 0, f & 2 != 0)
        } else {
            (b & 0x40 != 0, b & 0x80 != 0, false, false)
        };
        let child = kids.then(|| varint(&mut at));
        let e = Entry {
            len,
            label: label_bytes,
            rule,
            wildcard,
            exception,
            child,
        };
        if same(&e, label) {
            return Some(e);
        }
    }
    None
}

/// Whether `domain` (lower case, ASCII, no leading dot) is itself a public suffix, such as
/// `co.uk` or `github.io`, rather than a name below one. A name no rule matches counts as
/// a one-label suffix (the list's default `*` rule).
pub(crate) fn is_public_suffix(domain: &str) -> bool {
    let n = domain.split('.').count();
    let mut node = Some(ROOT);
    let (mut depth, mut best, mut wildcard) = (0, 1, false);
    for label in domain.rsplit('.') {
        if wildcard {
            best = best.max(depth + 1);
        }
        let Some(e) = node.and_then(|nd| find(nd, label)) else {
            break;
        };
        depth += 1;
        if e.exception {
            // The exception's own name is registrable, whatever the wildcard says.
            return false;
        }
        if e.rule {
            best = best.max(depth);
        }
        wildcard = e.wildcard;
        node = e.child;
    }
    n == best
}

#[cfg(test)]
mod tests {
    use super::is_public_suffix as sfx;

    #[test]
    fn normal_rules() {
        for d in [
            "com",
            "uk",
            "co.uk",
            "com.au",
            "pvt.k12.ma.us",
            "github.io",
            "blogspot.com",
        ] {
            assert!(sfx(d), "{d}");
        }
        for d in [
            "example.com",
            "www.co.uk",
            "example.co.uk",
            "foo.github.io",
            "a.b.example.com",
        ] {
            assert!(!sfx(d), "{d}");
        }
    }

    #[test]
    fn wildcard_and_exception() {
        // `*.ck` with `!www.ck`.
        assert!(sfx("ck"));
        assert!(sfx("foo.ck"));
        assert!(!sfx("a.foo.ck"));
        assert!(!sfx("www.ck"));
        assert!(!sfx("bar.www.ck"));
    }

    #[test]
    fn unknown_names_and_idn() {
        assert!(sfx("nosuchtld"));
        assert!(!sfx("example.nosuchtld"));
        // 公司.cn and 网络.cn are rules in the list.
        assert!(sfx("xn--55qx5d.cn"));
        assert!(!sfx("shop.xn--55qx5d.cn"));
        assert!(!sfx("under_score.com"));
    }
}
