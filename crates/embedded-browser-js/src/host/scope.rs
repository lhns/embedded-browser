//! The shadow shim's stylesheet rewrite (docs/js/j2-design.md section 18), engine-free.
//!
//! The shim renders a shadow tree as light DOM under a container element ([`ROOT_TAG`]) that is
//! the host's first child, so a component's sheet goes to the document after a simple rewrite:
//! - `:host`, `:host(X)` → the host's tag (with `X`); a combinator after it goes through the
//!   container (`:host > .a` → `T > eb-shadow-root > .a`);
//! - `:host-context(X)` → `X T`;
//! - `::slotted(X)` → `T > X` (the host's light children, which the shim leaves in place);
//! - `::part(n)` → `> eb-shadow-root [part~="n"]` after the compound it follows (in any sheet);
//! - any other selector is prefixed with `T > eb-shadow-root `, so it matches inside the
//!   shadow trees of hosts of that tag, nested ones included (the scoping is by tag, not by
//!   root).
//!
//! At-rules with rule blocks (`@media`, `@supports`, `@layer`, `@container`) are rewritten
//! inside; the others (`@keyframes`, `@font-face`, ...) and statements stay as they are.

/// The tag of the shim's shadow root container.
pub(crate) const ROOT_TAG: &str = "eb-shadow-root";

/// How deep at-rule blocks are rewritten; rules nested deeper are dropped.
const MAX_NESTING: usize = 8;

/// The top-level rules and statements of `css`, comments dropped.
pub(crate) fn rules(css: &str) -> Vec<String> {
    split_rules(&strip_comments(css))
}

/// The top-level rules and statements of `css` (no comments).
fn split_rules(css: &str) -> Vec<String> {
    let mut out = Vec::new();
    let b = css.as_bytes();
    let mut start = 0;
    let mut i = 0;
    let mut depth = 0usize;
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' => i = skip_string(b, i),
            b'\\' => i += 1,
            b'{' => depth += 1,
            b'}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    push_rule(&mut out, &css[start..=i]);
                    start = i + 1;
                }
            }
            b';' if depth == 0 => {
                push_rule(&mut out, &css[start..=i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    push_rule(&mut out, &css[start.min(css.len())..]);
    out
}

fn push_rule(out: &mut Vec<String>, r: &str) {
    let r = r.trim();
    if !r.is_empty() && r != ";" {
        out.push(r.to_owned());
    }
}

/// `css` scoped to the shadow trees of hosts tagged `host`; with an empty `host`, only
/// `::part()` is rewritten (a document sheet).
pub(crate) fn scope(css: &str, host: &str) -> String {
    let mut out = String::with_capacity(css.len() + css.len() / 4);
    for rule in rules(css) {
        scope_rule(&rule, host, &mut out, 0);
        out.push('\n');
    }
    out
}

fn scope_rule(rule: &str, host: &str, out: &mut String, depth: usize) {
    let Some(open) = find_top(rule, b'{') else {
        out.push_str(rule);
        return;
    };
    let (prelude, block) = (rule[..open].trim(), &rule[open..]);
    if let Some(at) = prelude.strip_prefix('@') {
        let name = at
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
            .next()
            .unwrap_or("");
        if matches!(
            name,
            "media" | "supports" | "layer" | "container" | "document"
        ) {
            if depth + 1 >= MAX_NESTING {
                return;
            }
            out.push_str(prelude);
            out.push_str(" {\n");
            let inner = block.strip_prefix('{').unwrap_or(block);
            let inner = inner.strip_suffix('}').unwrap_or(inner);
            for r in split_rules(inner) {
                scope_rule(&r, host, out, depth + 1);
                out.push('\n');
            }
            out.push('}');
        } else {
            out.push_str(rule);
        }
        return;
    }
    let selectors = split_top(prelude, b',');
    for (i, sel) in selectors.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&selector(sel.trim(), host));
    }
    out.push(' ');
    out.push_str(block);
}

/// One complex selector, scoped.
pub(crate) fn selector(sel: &str, host: &str) -> String {
    let parts = compounds(sel);
    if host.is_empty() {
        return parts
            .iter()
            .map(|p| part(p))
            .collect::<String>()
            .trim()
            .to_owned();
    }
    let root = format!("{host} > {ROOT_TAG}");
    // `::slotted(X)`: the host's light children.
    for p in &parts {
        if let Some(x) = func_arg(p, "::slotted(") {
            return list(&x, |x| format!("{host} > {x}"));
        }
    }
    let first = parts.first().map(String::as_str).unwrap_or("");
    if let Some(x) = func_arg(first, ":host-context(") {
        let rest = rest_after(first, ":host-context(");
        let tail: String = parts[1..].iter().map(|p| part(p)).collect();
        let into = if tail.trim().is_empty() {
            String::new()
        } else {
            format!(" > {ROOT_TAG}{tail}")
        };
        return list(&x, |x| format!("{x} {host}{rest}{into}"));
    }
    if let Some(after) = first.strip_prefix(":host") {
        let (inner, rest) = match func_arg(first, ":host(") {
            Some(x) => (x.trim().to_owned(), rest_after(first, ":host(")),
            None => (String::new(), after.to_owned()),
        };
        let tail: String = parts[1..].iter().map(|p| part(p)).collect();
        let into = match tail.trim().is_empty() {
            true => String::new(),
            false => format!(" > {ROOT_TAG}{tail}"),
        };
        return format!("{host}{inner}{rest}{into}");
    }
    let body: String = parts.iter().map(|p| part(p)).collect();
    format!("{root} {}", body.trim())
}

/// `f` of each selector of the list `x`, as a list.
fn list(x: &str, f: impl Fn(&str) -> String) -> String {
    split_top(x, b',')
        .iter()
        .map(|s| f(s.trim()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A compound (or a combinator token) with `::part(n)` rewritten.
fn part(p: &str) -> String {
    let Some(at) = p.find("::part(") else {
        return p.to_owned();
    };
    let name = func_arg(&p[at..], "::part(").unwrap_or_default();
    let rest = rest_after(&p[at..], "::part(");
    let names: String = name
        .split_ascii_whitespace()
        .map(|n| format!("[part~=\"{n}\"]"))
        .collect();
    format!("{} > {ROOT_TAG} {names}{rest}", &p[..at])
}

/// The argument of `name` (which ends in `(`) at the start of `p`, up to its matching `)`.
fn func_arg(p: &str, name: &str) -> Option<String> {
    let at = p.find(name)?;
    let start = at + name.len();
    let end = close_paren(p, start)?;
    Some(p[start..end].to_owned())
}

/// What follows `name(...)` in `p`.
fn rest_after(p: &str, name: &str) -> String {
    let Some(at) = p.find(name) else {
        return String::new();
    };
    match close_paren(p, at + name.len()) {
        Some(end) => p[end + 1..].to_owned(),
        None => String::new(),
    }
}

/// The index of the `)` closing a group opened just before `start`.
fn close_paren(p: &str, start: usize) -> Option<usize> {
    let b = p.as_bytes();
    let mut depth = 1;
    let mut i = start;
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' => i = skip_string(b, i),
            b'\\' => i += 1,
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// A selector as compounds and combinators, in order: combinator tokens keep their spaces
/// (`" > "`, `" "`), so joining them gives the selector back.
fn compounds(sel: &str) -> Vec<String> {
    let b = sel.as_bytes();
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut i = 0;
    let mut depth = 0usize;
    while i < b.len() {
        let c = b[i];
        match c {
            b'"' | b'\'' => {
                let end = skip_string(b, i);
                cur.push_str(&sel[i..=end.min(b.len() - 1)]);
                i = end + 1;
                continue;
            }
            b'\\' if i + 1 < b.len() => {
                // The escaped character whole, whatever its length.
                let ch = sel[i + 1..].chars().next().unwrap_or(' ');
                cur.push('\\');
                cur.push(ch);
                i += 1 + ch.len_utf8();
                continue;
            }
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 && (c.is_ascii_whitespace() || matches!(c, b'>' | b'+' | b'~')) {
            // A combinator: whitespace around one of `>+~`, or whitespace alone.
            let mut j = i;
            let mut comb = None;
            while j < b.len() && (b[j].is_ascii_whitespace() || matches!(b[j], b'>' | b'+' | b'~'))
            {
                if !b[j].is_ascii_whitespace() {
                    comb = Some(b[j] as char);
                }
                j += 1;
            }
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            if j < b.len() {
                out.push(match comb {
                    Some(c) => format!(" {c} "),
                    None => " ".into(),
                });
            }
            i = j;
            continue;
        }
        // The next character starts at a char boundary: copy it whole.
        let ch = sel[i..].chars().next().unwrap_or(' ');
        cur.push(ch);
        i += ch.len_utf8();
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// `s` split at top-level `sep` (outside strings, parentheses and brackets).
fn split_top(s: &str, sep: u8) -> Vec<&str> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let (mut start, mut depth, mut i) = (0, 0usize, 0);
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' => i = skip_string(b, i),
            b'\\' => i += 1,
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            c if c == sep && depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&s[start..]);
    out
}

/// The first top-level `c` (outside strings and parentheses).
fn find_top(s: &str, c: u8) -> Option<usize> {
    let b = s.as_bytes();
    let (mut depth, mut i) = (0usize, 0);
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' => i = skip_string(b, i),
            b'\\' => i += 1,
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            x if x == c && depth == 0 => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

/// The index of the quote closing the string that opens at `at`.
fn skip_string(b: &[u8], at: usize) -> usize {
    let q = b[at];
    let mut i = at + 1;
    while i < b.len() && b[i] != q {
        if b[i] == b'\\' {
            i += 1;
        }
        i += 1;
    }
    i.min(b.len().saturating_sub(1)).max(at)
}

fn strip_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(at) = rest.find("/*") {
        out.push_str(&rest[..at]);
        rest = match rest[at + 2..].find("*/") {
            Some(end) => &rest[at + 2 + end + 2..],
            None => "",
        };
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_split_at_the_top_level() {
        let r = rules("/* c */ a { b: c } @media (x) { d { e: f } } @import 'x;y'; g{h:'}'}");
        assert_eq!(
            r,
            [
                "a { b: c }",
                "@media (x) { d { e: f } }",
                "@import 'x;y';",
                "g{h:'}'}"
            ]
        );
    }

    #[test]
    fn host_forms_become_the_host_tag() {
        let s = |x| selector(x, "x-card");
        assert_eq!(s(":host"), "x-card");
        assert_eq!(s(":host([open])"), "x-card[open]");
        assert_eq!(s(":host(.a):hover"), "x-card.a:hover");
        assert_eq!(s(":host > .a"), "x-card > eb-shadow-root > .a");
        assert_eq!(s(":host .a"), "x-card > eb-shadow-root .a");
        assert_eq!(
            s(":host-context(.dark) p"),
            ".dark x-card > eb-shadow-root p"
        );
        assert_eq!(s(":host(:state(on))"), "x-card:state(on)");
    }

    #[test]
    fn other_selectors_are_scoped_to_the_container() {
        let s = |x| selector(x, "x-card");
        assert_eq!(s(".a > b"), "x-card > eb-shadow-root .a > b");
        assert_eq!(s("::slotted(*)"), "x-card > *");
        assert_eq!(s("slot::slotted(p.b)"), "x-card > p.b");
        assert_eq!(
            s("a[title=\"x y\"]"),
            "x-card > eb-shadow-root a[title=\"x y\"]"
        );
        assert_eq!(
            s("x-icon::part(svg)"),
            "x-card > eb-shadow-root x-icon > eb-shadow-root [part~=\"svg\"]"
        );
    }

    #[test]
    fn broken_and_deep_css_does_not_panic() {
        // Unterminated blocks, non-ASCII after a brace and after an escape.
        for css in [
            "@media x {",
            "@media x { \u{e9}",
            ".a\\\u{e9} {}",
            "a { b",
            "\\",
        ] {
            scope(css, "x-c");
        }
        assert_eq!(
            selector(".a\\\u{e9}", "x-c"),
            "x-c > eb-shadow-root .a\\\u{e9}"
        );
        // Deep nesting is bounded: rules past the limit are dropped.
        let deep = "@media a{".repeat(20_000) + "p{}" + &"}".repeat(20_000);
        let out = scope(&deep, "x-c");
        assert!(!out.contains("p {}") && out.len() < 1000, "{}", out.len());
        let ok = "@media a{".repeat(3) + "p{}" + &"}".repeat(3);
        assert!(scope(&ok, "x-c").contains("x-c > eb-shadow-root p {}"));
    }

    #[test]
    fn selector_lists_in_functions_scope_each() {
        assert_eq!(selector("::slotted(a, b)", "x-c"), "x-c > a, x-c > b");
        assert_eq!(selector(":host-context(.a, .b)", "x-c"), ".a x-c, .b x-c");
    }

    #[test]
    fn a_document_sheet_only_rewrites_parts() {
        assert_eq!(selector("a b", ""), "a b");
        assert_eq!(
            selector("x-card::part(head):hover", ""),
            "x-card > eb-shadow-root [part~=\"head\"]:hover"
        );
    }

    #[test]
    fn a_sheet_is_scoped_rule_by_rule() {
        let css = ":host{display:block} .a, :host([x]) .b {color:red}
                   @media (min-width: 10px) { p { margin: 0 } }
                   @keyframes k { from { opacity: 0 } }";
        let out = scope(css, "x-c");
        assert_eq!(
            out,
            "x-c {display:block}\n\
             x-c > eb-shadow-root .a, x-c[x] > eb-shadow-root .b {color:red}\n\
             @media (min-width: 10px) {\nx-c > eb-shadow-root p { margin: 0 }\n}\n\
             @keyframes k { from { opacity: 0 } }\n"
        );
    }
}
