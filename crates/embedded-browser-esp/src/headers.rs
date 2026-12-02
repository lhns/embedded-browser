//! Which response headers `EspNet` hands to the core. No ESP-IDF types, so it builds and
//! tests on the host (`rustc --edition 2024 --test headers.rs`, run by CI; the crate itself
//! builds only for the ESP targets).

/// Headers passed on to the engine: the HTTP cache reads the first six, the core decodes by
/// `content-encoding`, follows redirects by `location` and keeps cookies from `set-cookie`.
pub const KEPT: [&str; 9] = [
    "etag",
    "last-modified",
    "cache-control",
    "expires",
    "date",
    "vary",
    "content-encoding",
    "location",
    "set-cookie",
];

/// The kept headers of `all`, in order and with repeats (several `Set-Cookie`).
pub fn kept(all: &[(String, String)]) -> Vec<(String, String)> {
    all.iter()
        .filter(|(k, _)| KEPT.iter().any(|n| k.eq_ignore_ascii_case(n)))
        .cloned()
        .collect()
}

/// The first header called `name`, compared without case.
pub fn first<'a>(all: &'a [(String, String)], name: &str) -> Option<&'a str> {
    all.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// A request header the client may send: `esp_http_client_set_header` copies name and value
/// into the request as they are, so a CR or LF (or NUL, which cuts the C string) would inject
/// headers or a second request. The core validates too; this is the adapter's own check.
pub fn sendable(name: &str, value: &str) -> bool {
    !name.is_empty()
        && !name.bytes().any(|b| b <= b' ' || b == b':' || b == 0x7f)
        && !value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(k: &str, v: &str) -> (String, String) {
        (k.to_owned(), v.to_owned())
    }

    #[test]
    fn every_set_cookie_is_kept_in_order() {
        let all = [
            h("Content-Type", "text/html"),
            h("Set-Cookie", "a=1; Path=/"),
            h("ETag", "\"x\""),
            h("set-cookie", "b=2"),
            h("Server", "nginx"),
            h("SET-COOKIE", "c=3"),
        ];
        assert_eq!(
            kept(&all),
            [
                h("Set-Cookie", "a=1; Path=/"),
                h("ETag", "\"x\""),
                h("set-cookie", "b=2"),
                h("SET-COOKIE", "c=3"),
            ]
        );
    }

    #[test]
    fn location_is_kept_and_lookup_ignores_case() {
        let all = [h("LOCATION", "/next"), h("Content-Length", "5")];
        assert_eq!(kept(&all), [h("LOCATION", "/next")]);
        assert_eq!(first(&all, "content-length"), Some("5"));
        assert_eq!(first(&all, "etag"), None);
    }

    #[test]
    fn headers_with_line_breaks_are_not_sendable() {
        assert!(sendable("Cookie", "a=b; c=d"));
        assert!(!sendable("Cookie", "a=b\r\nX-Evil: 1"));
        assert!(!sendable("Cookie", "a\nb"));
        assert!(!sendable("X\r\nY", "v"));
        assert!(!sendable("X Y", "v"));
        assert!(!sendable("", "v"));
        assert!(!sendable("A", "a\0b"));
    }
}
