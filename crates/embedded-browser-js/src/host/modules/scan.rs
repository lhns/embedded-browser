//! The static imports of a module's source, found before it is compiled.
//!
//! QuickJS resolves a module's static imports while it compiles it, through a synchronous
//! loader, so the host fetches a module's whole static graph first. This scanner finds the
//! specifiers of `import ... from "x"`, `import "x"`, `export * from "x"` and
//! `export { ... } from "x"`. It is a lexer, not a parser: comments, strings, template
//! literals and regular expressions are skipped, and a `/` is a regular expression where an
//! expression may start (the usual heuristic: after a `)` it is a division). A specifier it
//! finds in code that is not an import costs a fetch; one it misses fails that import.

/// Most static imports one module may have; past it the module fails.
pub(crate) const MAX_IMPORTS: usize = 512;
/// The longest specifier; a longer one fails the module.
pub(crate) const MAX_SPECIFIER: usize = 2048;

/// The specifiers in source order, each once. Linear in the source; fails past
/// `MAX_IMPORTS` specifiers or for one longer than `MAX_SPECIFIER` bytes, so what a module
/// keeps of its imports is bounded.
pub(crate) fn static_imports(src: &str) -> Result<Vec<String>, String> {
    let mut lex = Lexer {
        s: src.as_bytes(),
        i: 0,
        braces: Vec::new(),
        regex_ok: true,
    };
    let mut out: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut st = St::Idle;
    let mut prev_dot = false;
    while let Some(t) = lex.next() {
        // A token an import statement cannot hold ends it; then it may start the next one.
        let mut again = true;
        while again {
            again = false;
            st = match (st, &t) {
                (St::Idle, Tok::Ident(b"import")) if !prev_dot => St::Import,
                (St::Idle, Tok::Ident(b"export")) if !prev_dot => St::Export,
                (St::Idle, _) => St::Idle,
                (St::Import, Tok::Str(s)) | (St::From, Tok::Str(s)) => {
                    if s.len() > MAX_SPECIFIER {
                        return Err("an import specifier is too long".into());
                    }
                    let s = lex.string(s.clone());
                    if seen.insert(s.clone()) {
                        if out.len() == MAX_IMPORTS {
                            return Err(format!("more than {MAX_IMPORTS} imports"));
                        }
                        out.push(s);
                    }
                    St::Idle
                }
                // `import(...)`, `import.meta`.
                (St::Import, Tok::Punct(b'(' | b'.')) => St::Idle,
                (St::Import | St::Clause | St::From, Tok::Ident(b"from")) => St::From,
                (St::Import | St::Clause | St::From, Tok::Ident(_))
                | (St::Import | St::Clause | St::From, Tok::Punct(b',' | b'{' | b'}' | b'*'))
                | (St::Clause, Tok::Str(_)) => St::Clause,
                (St::Export, Tok::Punct(b'*')) => St::Clause,
                (St::Export, Tok::Punct(b'{')) => St::List,
                (St::List, Tok::Punct(b'}')) => St::ListEnd,
                (St::List, Tok::Ident(_) | Tok::Str(_) | Tok::Punct(b',')) => St::List,
                (St::ListEnd, Tok::Ident(b"from")) => St::From,
                _ => {
                    again = true;
                    St::Idle
                }
            };
        }
        prev_dot = matches!(t, Tok::Punct(b'.'));
    }
    Ok(out)
}

#[derive(Clone, Copy)]
enum St {
    Idle,
    /// After `import`.
    Import,
    /// Inside an import clause, or after `export *`.
    Clause,
    /// After `from`: a string is the specifier.
    From,
    /// After `export`.
    Export,
    /// Inside `export { ... }`.
    List,
    /// After its `}`: `from` makes it a re-export.
    ListEnd,
}

enum Tok<'a> {
    Ident(&'a [u8]),
    /// A string literal's bytes between the quotes, escapes included.
    Str(std::ops::Range<usize>),
    Punct(u8),
    /// Numbers, template literals, regular expressions.
    Other,
}

struct Lexer<'a> {
    s: &'a [u8],
    i: usize,
    /// Open `{`: `true` for a template literal's `${`.
    braces: Vec<bool>,
    /// Whether a `/` here starts a regular expression.
    regex_ok: bool,
}

/// Keywords after which an expression starts.
const BEFORE_EXPR: [&[u8]; 14] = [
    b"return",
    b"typeof",
    b"instanceof",
    b"in",
    b"of",
    b"new",
    b"delete",
    b"void",
    b"throw",
    b"case",
    b"do",
    b"else",
    b"yield",
    b"await",
];

fn ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80 || b == b'\\'
}

impl<'a> Lexer<'a> {
    fn peek(&self, k: usize) -> u8 {
        self.s.get(self.i + k).copied().unwrap_or(0)
    }

    fn next(&mut self) -> Option<Tok<'a>> {
        loop {
            let b = *self.s.get(self.i)?;
            match b {
                b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c => self.i += 1,
                b'/' if self.peek(1) == b'/' => {
                    while self.i < self.s.len() && self.s[self.i] != b'\n' {
                        self.i += 1;
                    }
                }
                b'/' if self.peek(1) == b'*' => {
                    self.i += 2;
                    while self.i < self.s.len() && !(self.s[self.i] == b'*' && self.peek(1) == b'/')
                    {
                        self.i += 1;
                    }
                    self.i += 2;
                }
                _ => break,
            }
        }
        let b = self.s[self.i];
        let start = self.i;
        let tok = match b {
            b'\'' | b'"' => {
                self.i += 1;
                while self.i < self.s.len() {
                    match self.s[self.i] {
                        b'\\' => self.i += 2,
                        // An unterminated string ends at the line, which also recovers from a
                        // `/` misread as a division before a quote in a regular expression.
                        b'\n' => break,
                        c if c == b => break,
                        _ => self.i += 1,
                    }
                }
                let end = self.i.min(self.s.len());
                self.i += 1;
                self.regex_ok = false;
                Tok::Str(start + 1..end)
            }
            b'`' => {
                self.i += 1;
                self.template();
                Tok::Other
            }
            b'}' if self.braces.last() == Some(&true) => {
                self.braces.pop();
                self.i += 1;
                self.template();
                Tok::Other
            }
            b'/' if self.regex_ok => {
                self.regex();
                self.regex_ok = false;
                Tok::Other
            }
            b'0'..=b'9' => {
                while self.i < self.s.len()
                    && (ident_byte(self.s[self.i]) || self.s[self.i] == b'.')
                {
                    self.i += 1;
                }
                self.regex_ok = false;
                Tok::Other
            }
            b'.' if self.peek(1).is_ascii_digit() => {
                self.i += 1;
                while self.i < self.s.len() && ident_byte(self.s[self.i]) {
                    self.i += 1;
                }
                self.regex_ok = false;
                Tok::Other
            }
            c if ident_byte(c) || c == b'#' => {
                self.i += 1;
                while self.i < self.s.len() && ident_byte(self.s[self.i]) {
                    self.i += 1;
                }
                let word = &self.s[start..self.i];
                self.regex_ok = BEFORE_EXPR.contains(&word);
                Tok::Ident(word)
            }
            c => {
                self.i += 1;
                match c {
                    b'{' => self.braces.push(false),
                    b'}' => {
                        self.braces.pop();
                    }
                    _ => {}
                }
                // A `/` after `)` or `]` divides; after `}` it is more often a statement's
                // start than an object literal divided.
                self.regex_ok = !matches!(c, b')' | b']');
                Tok::Punct(c)
            }
        };
        Some(tok)
    }

    /// From inside a template literal to its end or its next `${`.
    fn template(&mut self) {
        while self.i < self.s.len() {
            match self.s[self.i] {
                b'\\' => self.i += 2,
                b'`' => {
                    self.i += 1;
                    self.regex_ok = false;
                    return;
                }
                b'$' if self.peek(1) == b'{' => {
                    self.i += 2;
                    self.braces.push(true);
                    self.regex_ok = true;
                    return;
                }
                _ => self.i += 1,
            }
        }
    }

    fn regex(&mut self) {
        self.i += 1;
        let mut class = false;
        while self.i < self.s.len() {
            match self.s[self.i] {
                b'\\' => self.i += 1,
                b'\n' => break,
                b'[' => class = true,
                b']' => class = false,
                b'/' if !class => {
                    self.i += 1;
                    break;
                }
                _ => {}
            }
            self.i += 1;
        }
        while self.i < self.s.len() && ident_byte(self.s[self.i]) {
            self.i += 1;
        }
    }

    /// A string literal's value (simple escapes only: specifiers rarely have any).
    fn string(&self, r: std::ops::Range<usize>) -> String {
        let raw = String::from_utf8_lossy(&self.s[r]);
        if !raw.contains('\\') {
            return raw.into_owned();
        }
        let mut out = String::with_capacity(raw.len());
        let mut chars = raw.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('u') => {
                    let hex: String = chars.by_ref().take(4).collect();
                    if let Some(c) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                        out.push(c);
                    }
                }
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(c) => out.push(c),
                None => {}
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::static_imports;

    fn imports(src: &str) -> Vec<String> {
        static_imports(src).unwrap()
    }

    #[test]
    fn finds_every_static_form() {
        let src = r#"
            import "./side.js";
            import a from './default.js';
            import * as ns from "./ns.js";
            import { b, c as d } from "./named.js";
            import e, { f } from "./both.js";
            import g, * as h from "./both-ns.js";
            import { "string name" as i } from "./string-name.js";
            import from from "./from.js";
            export * from "./star.js";
            export * as all from "./star-ns.js";
            export { j, k as l } from "./reexport.js";
            export { m };
            export const n = 1;
            import j2 from "./with.json" with { type: "json" };
        "#;
        assert_eq!(
            imports(src),
            [
                "./side.js",
                "./default.js",
                "./ns.js",
                "./named.js",
                "./both.js",
                "./both-ns.js",
                "./string-name.js",
                "./from.js",
                "./star.js",
                "./star-ns.js",
                "./reexport.js",
                "./with.json",
            ]
        );
    }

    #[test]
    fn skips_dynamic_imports_meta_comments_strings_and_regexes() {
        let src = r#"
            // import "./line-comment.js";
            /* import "./block-comment.js"; */
            const s = 'import "./in-string.js"';
            const t = `import "./in-template.js" ${ "import './in-expr.js'" } import "./x.js"`;
            const r = /import "\.\/in-regex.js"/g;
            const q = a / 2; import "./after-division.js";
            if (x) y = import("./dynamic.js");
            const u = import.meta.url;
            obj.import("./method.js");
            export { m } ; import "./after-list.js";
        "#;
        assert_eq!(imports(src), ["./after-division.js", "./after-list.js"]);
    }

    #[test]
    fn minified_and_escaped() {
        assert_eq!(
            imports(r#"import{a as b}from"./m.js";import"./n.js";export*from"./o.js";"#),
            ["./m.js", "./n.js", "./o.js"]
        );
        assert_eq!(imports(r#"import "./a.js";"#), ["./a.js"]);
        // Each once.
        assert_eq!(
            imports(r#"import "./a.js"; import {x} from "./a.js";"#),
            ["./a.js"]
        );
    }

    #[test]
    fn regex_after_keywords_and_templates_with_braces() {
        let src = r#"
            function f() { return /"/.test(x); }
            const t = `${ {a: 1}.a } "`;
            import "./ok.js";
        "#;
        assert_eq!(imports(src), ["./ok.js"]);
    }
}

#[cfg(test)]
mod bounds {
    use super::{MAX_IMPORTS, static_imports};

    /// A 512 KB module of distinct imports: linear, and refused past the cap (it took 21 s
    /// in a debug build while each specifier was checked against all before it).
    #[test]
    fn many_distinct_imports_are_cut_off_quickly() {
        let mut s = String::new();
        let mut n = 0;
        while s.len() < 512 << 10 {
            s += &format!("import\"{n}\";");
            n += 1;
        }
        // Best of three: it tells linear (milliseconds) from quadratic (seconds) work, and a
        // busy machine can stall one run, not all.
        let fastest = (0..3)
            .map(|_| {
                let t = std::time::Instant::now();
                assert!(static_imports(&s).is_err());
                t.elapsed()
            })
            .min()
            .unwrap();
        assert!(fastest.as_millis() < 1000, "{fastest:?}");
        let ok: String = (0..MAX_IMPORTS)
            .map(|i| format!("import \"./{i}.js\";"))
            .collect();
        assert_eq!(static_imports(&ok).unwrap().len(), MAX_IMPORTS);
        let long = format!("import \"{}\";", "a".repeat(4096));
        assert!(static_imports(&long).is_err());
    }

    /// Random token soup never panics or loops.
    #[test]
    fn fuzz() {
        let alphabet = [
            "import", "export", "from", "{", "}", "(", ")", "/", "*", "`", "${", "'", "\"", "\\",
            "
", "é", "😀", "/*", "//", "a", " ", ",", ".", "0", "#", "<", "x",
        ];
        let mut seed: u64 = 12345;
        for _ in 0..20_000 {
            let mut s = String::new();
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let len = (seed >> 58) as usize + 1;
            for _ in 0..len {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                s += alphabet[(seed >> 33) as usize % alphabet.len()];
            }
            let _ = static_imports(&s);
        }
    }
}
