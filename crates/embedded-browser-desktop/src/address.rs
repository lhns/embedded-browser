//! What the address bar makes of what was typed into it: a URL, a local file, or a search.

use std::path::Path;

/// The search for text that is not an address: DuckDuckGo Lite, which needs no
/// scripts.
/// `about:blank`: an empty page (the core loads `data:` itself; the `Net` has no `about:`).
const BLANK: &str = "data:text/html,";

pub const SEARCH: &str = "https://lite.duckduckgo.com/lite/?q=";

/// `--search`: another engine, as the URL its query is appended to.
static SEARCH_URL: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Use `prefix` (`https://example.com/search?q=`) for searches from the address bar. Once,
/// at start.
pub fn set_search(prefix: &str) {
    let _ = SEARCH_URL.set(prefix.to_owned());
}

fn search() -> &'static str {
    SEARCH_URL.get().map_or(SEARCH, String::as_str)
}

/// The URL to load for the address bar's `input`, or `None` for blank input.
///
/// - A URL with a scheme the browser loads (`http`, `https`, `file`, `data`, `about`) stays
///   as it is.
/// - A path that exists on disk (an absolute or `./` path, or a file name relative to the
///   working folder) becomes a `file:` URL.
/// - `localhost`, an IP address or a name with a dot and no spaces (`example.com/a`) gets
///   `http://` for local and private hosts, else `https://`.
/// - Anything else is a search.
pub fn resolve(input: &str) -> Option<String> {
    let text = input.trim();
    if text.is_empty() {
        return None;
    }
    if text.eq_ignore_ascii_case("about:blank") {
        return Some(BLANK.into());
    }
    if let Some((scheme, _)) = text.split_once(':')
        && ["http", "https", "file", "data", "about"]
            .contains(&scheme.to_ascii_lowercase().as_str())
        && let Ok(url) = url::Url::parse(text)
    {
        // As the URL parser writes it (`FILE:` is `file:`).
        return Some(url.into());
    }
    if local_shape(text)
        && (looks_like_path(text) || Path::new(text).is_file())
        && Path::new(text).exists()
    {
        let abs = std::path::absolute(text).ok()?;
        return url::Url::from_file_path(abs).ok().map(String::from);
    }
    if !text.contains(char::is_whitespace) {
        let host = text
            .split(['/', '?', '#'])
            .next()
            .unwrap_or_default()
            .rsplit('@')
            .next()
            .unwrap_or_default();
        let name = host_name(host);
        let local = name.eq_ignore_ascii_case("localhost")
            || name.ends_with(".localhost")
            || name.ends_with(".local")
            || name.ends_with(".lan")
            || is_private_literal(name);
        let hostlike =
            local || (name.contains('.') && !name.starts_with('.') && !name.ends_with('.'));
        if hostlike {
            let scheme = if local { "http" } else { "https" };
            let candidate = format!("{scheme}://{text}");
            if let Ok(u) = url::Url::parse(&candidate)
                && u.host_str().is_some()
            {
                return Some(u.into());
            }
        }
    }
    Some(format!("{}{}", search(), query(text)))
}

/// The name part of `host[:port]` (an IPv6 literal keeps its brackets).
fn host_name(host: &str) -> &str {
    if host.starts_with('[') {
        return host.split(']').next().map_or(host, |h| &host[..=h.len()]);
    }
    host.split(':').next().unwrap_or(host)
}

fn is_private_literal(name: &str) -> bool {
    let name = name.trim_start_matches('[').trim_end_matches(']');
    name.parse::<std::net::IpAddr>()
        .is_ok_and(embedded_browser::is_private_ip)
}

/// Whether `text` may be looked up on disk. Never a path that Windows reads as a UNC or
/// device path: two separators first, in any mix (`\\server`, `//server`, `/\server`,
/// `\\?\UNC\`, `\\.\pipe`), or the NT prefix `\??\`. Checking that one exists would already
/// reach a share over SMB. What is left is drive-absolute, rooted on the current drive, or
/// relative to the working folder.
fn local_shape(text: &str) -> bool {
    let sep = |c: Option<char>| c.is_some_and(|c| c == '/' || c == '\\');
    let mut chars = text.chars();
    let double = sep(chars.next()) && sep(chars.next());
    !double && !text.starts_with(r"\??\")
}

fn looks_like_path(text: &str) -> bool {
    text.starts_with('/')
        || text.starts_with("./")
        || text.starts_with("../")
        || text.starts_with('~')
        || text.as_bytes().get(1) == Some(&b':') && text.as_bytes()[0].is_ascii_alphabetic()
}

/// `text` as a query component: unreserved bytes as they are, spaces as `+`, the rest `%XX`.
fn query(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(char::from(b));
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// What the address bar shows for a page's URL: the URL as it is, except the search page,
/// which shows its query.
pub fn display(url: &str) -> String {
    if url == BLANK {
        return "about:blank".into();
    }
    if let Some(rest) = url.strip_prefix(search()) {
        let q = rest.split(['&', '#']).next().unwrap_or_default();
        if let Some((_, v)) = url::form_urlencoded::parse(format!("q={q}").as_bytes()).next() {
            return v.into_owned();
        }
    }
    url.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_with_a_scheme_stay() {
        for u in [
            "https://example.com/",
            "http://a.b/c?d#e",
            "file:///tmp/x.html",
            "data:text/html,<p>hi",
        ] {
            assert_eq!(resolve(u).as_deref(), Some(u));
        }
        assert_eq!(
            resolve("  https://example.com/  ").as_deref(),
            Some("https://example.com/")
        );
    }

    #[test]
    fn host_names_get_https_and_local_hosts_http() {
        assert_eq!(
            resolve("example.com").as_deref(),
            Some("https://example.com/")
        );
        assert_eq!(
            resolve("en.wikipedia.org/wiki/Rust").as_deref(),
            Some("https://en.wikipedia.org/wiki/Rust")
        );
        assert_eq!(
            resolve("localhost:8080").as_deref(),
            Some("http://localhost:8080/")
        );
        assert_eq!(
            resolve("192.168.1.10").as_deref(),
            Some("http://192.168.1.10/")
        );
        assert_eq!(
            resolve("homeassistant.local:8123").as_deref(),
            Some("http://homeassistant.local:8123/")
        );
        assert_eq!(
            resolve("[::1]:3000/x").as_deref(),
            Some("http://[::1]:3000/x")
        );
        assert_eq!(resolve("8.8.8.8").as_deref(), Some("https://8.8.8.8/"));
    }

    #[test]
    fn other_text_is_a_search() {
        assert_eq!(
            resolve("rust lang").as_deref(),
            Some("https://lite.duckduckgo.com/lite/?q=rust+lang")
        );
        assert_eq!(
            resolve("c++").as_deref(),
            Some("https://lite.duckduckgo.com/lite/?q=c%2B%2B")
        );
        assert_eq!(
            resolve("what is example.com").as_deref(),
            Some("https://lite.duckduckgo.com/lite/?q=what+is+example.com")
        );
        // A single word without a dot is a search, not a host.
        assert_eq!(
            resolve("servo").as_deref(),
            Some("https://lite.duckduckgo.com/lite/?q=servo")
        );
        // An unknown scheme is not loaded as such.
        assert!(resolve("javascript:alert(1)").unwrap().starts_with(SEARCH));
        assert_eq!(resolve("   "), None);
    }

    #[test]
    fn existing_paths_become_file_urls() {
        let dir = std::env::temp_dir();
        let file = dir.join(format!("eb-address-{}.html", std::process::id()));
        std::fs::write(&file, "<p>x").unwrap();
        let got = resolve(file.to_str().unwrap()).unwrap();
        let _ = std::fs::remove_file(&file);
        assert!(got.starts_with("file:///"), "{got}");
        assert!(got.ends_with(".html"), "{got}");
        // A relative file name, as on the command line.
        let here = std::env::current_dir().unwrap();
        let rel = Path::new("Cargo.toml");
        assert!(here.join(rel).is_file());
        assert!(resolve("Cargo.toml").unwrap().starts_with("file:///"));
    }

    #[test]
    fn about_blank_is_an_empty_page() {
        assert_eq!(resolve("about:blank").as_deref(), Some(BLANK));
        assert_eq!(display(BLANK), "about:blank");
    }

    #[test]
    fn unc_paths_are_not_opened() {
        for t in [
            r"\\server\share\x.html",
            "//server/share/x.html",
            r"/\server\share\x.html",
            r"\/server/share/x.html",
            r"\\?\UNC\server\share\x.html",
            r"\\.\pipe\x",
            r"\??\UNC\server\share\x.html",
        ] {
            assert!(!local_shape(t), "{t}");
            assert!(!resolve(t).unwrap().starts_with("file:"), "{t}");
        }
        assert!(local_shape(r"C:\Users\x.html") && local_shape("./x.html"));
        assert!(local_shape("x.html") && local_shape(r"\x.html"));
        // A typed URL comes back as the URL parser writes it: `FILE:` is `file:`.
        assert_eq!(
            resolve("FILE:///tmp/x.html").as_deref(),
            Some("file:///tmp/x.html")
        );
    }

    #[test]
    fn the_search_page_shows_its_query() {
        let url = resolve("rust lang").unwrap();
        assert_eq!(display(&url), "rust lang");
        assert_eq!(display("https://example.com/"), "https://example.com/");
    }
}
