//! The cookie jar (RFC 6265, trimmed): `Set-Cookie` from responses, a `Cookie` header on
//! matching requests. It lives in the core so every [`Net`](crate::Net) adapter gets it
//! (`wire.rs` hooks it in).
//!
//! Scope: name and value, `Domain`, `Path`, `Expires`, `Max-Age`, `Secure`, `HttpOnly`.
//! `SameSite`: a request a page makes ([`Request::initiator`](crate::Request::initiator)) to
//! another site (registrable domain, [`site`]) carries no `Lax` or `Strict` cookie: its
//! subresources, its scripts' requests and the navigations its scripts start. A navigation
//! the user starts carries them all; so does every request with `SameSite` unset or `None`.
//!
//! Public suffixes: the Public Suffix List, as a compact table in [`crate::psl`]. A `Domain`
//! attribute is refused when it is a public suffix (`com`, `co.uk`, `github.io`, `*.ck`) or
//! does not cover the request host, except that a `Domain` equal to a suffix host keeps
//! the cookie host-only (RFC 6265). A trailing dot on host or `Domain` is ignored. An IP host
//! only gets host-only cookies. Without `Domain` a cookie is host-only.
//!
//! Limits: [`Limits::cookies_per_domain`](crate::Limits) and `cookie_bytes`; the oldest
//! cookie goes first. One cookie's name plus value is at most [`MAX_PAIR`] bytes.
//!
//! Persistence: [`Jar::encode`] and [`Jar::load`], text, one cookie per line. Session
//! cookies (no `Expires` or `Max-Age`) are not written. While the clock is not set (before
//! 2020) every new cookie is a session cookie and nothing expires.

use url::Url;

use crate::cache::{CLOCK_SET, parse_http_date};
use crate::psl::is_public_suffix;

/// Longest accepted name plus value.
const MAX_PAIR: usize = 4096;
/// The store key of the persisted jar.
pub(crate) const STORE_KEY: &str = "cookies.jar";
const MAGIC: &str = "EBJ1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SameSite {
    Unset,
    None,
    Lax,
    Strict,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Cookie {
    pub name: String,
    pub value: String,
    /// Lower case, no leading dot.
    pub domain: String,
    /// Only the exact host (no `Domain` attribute).
    pub host_only: bool,
    pub path: String,
    /// Unix seconds; none for a session cookie.
    pub expires: Option<u64>,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: SameSite,
}

impl Cookie {
    fn bytes(&self) -> usize {
        self.name.len() + self.value.len() + self.domain.len() + self.path.len()
    }

    fn expired(&self, now: u64) -> bool {
        now >= CLOCK_SET && self.expires.is_some_and(|e| e <= now)
    }

    fn same_key(&self, o: &Cookie) -> bool {
        self.name == o.name && self.domain == o.domain && self.path == o.path
    }

    fn matches(&self, host: &str, path: &str, https: bool) -> bool {
        let domain_ok = if self.host_only {
            host == self.domain
        } else {
            domain_match(host, &self.domain)
        };
        domain_ok && path_match(path, &self.path) && (https || !self.secure)
    }
}

fn domain_match(host: &str, domain: &str) -> bool {
    host == domain
        || (!is_ip(host)
            && host.len() > domain.len()
            && host.ends_with(domain)
            && host.as_bytes()[host.len() - domain.len() - 1] == b'.')
}

fn path_match(request: &str, cookie: &str) -> bool {
    request == cookie
        || (request.starts_with(cookie)
            && (cookie.ends_with('/') || request.as_bytes()[cookie.len()] == b'/'))
}

fn is_ip(host: &str) -> bool {
    host.starts_with('[') || host.parse::<std::net::Ipv4Addr>().is_ok()
}

/// The site of a host, for `SameSite`: its registrable domain (one label below its public
/// suffix), the host itself for an IP address or a public suffix.
pub(crate) fn site(host: &str) -> String {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if is_ip(&host) || is_public_suffix(&host) {
        return host;
    }
    let mut below = host.as_str();
    while let Some((_, rest)) = below.split_once('.') {
        if is_public_suffix(rest) {
            return below.to_owned();
        }
        below = rest;
    }
    host
}

/// The directory of a request path, the default `Path` of a cookie.
fn default_path(path: &str) -> String {
    match path.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => path[..i].into(),
    }
}

/// The lower-case host of `url` without the trailing dot of a fully qualified name.
fn host_of(url: &Url) -> Option<String> {
    Some(url.host_str()?.trim_end_matches('.').to_ascii_lowercase())
}

/// Parse one `Set-Cookie` header received for `url` at time `now`. A refused cookie gives none.
pub(crate) fn parse(header: &str, url: &Url, now: u64) -> Option<Cookie> {
    let host = host_of(url)?;
    let https = url.scheme() == "https";
    let mut parts = header.split(';');
    let (name, value) = parts.next()?.split_once('=')?;
    let (name, value) = (name.trim(), value.trim());
    let clean = |s: &str| !s.chars().any(char::is_control);
    if name.is_empty() || name.len() + value.len() > MAX_PAIR || !clean(name) || !clean(value) {
        return None;
    }
    let mut c = Cookie {
        name: name.into(),
        value: value.into(),
        domain: host.clone(),
        host_only: true,
        path: default_path(url.path()),
        expires: None,
        secure: false,
        http_only: false,
        same_site: SameSite::Unset,
    };
    let (mut expires, mut max_age) = (None, None);
    for attr in parts {
        let (key, val) = attr.split_once('=').unwrap_or((attr, ""));
        let (key, val) = (key.trim().to_ascii_lowercase(), val.trim());
        match key.as_str() {
            "domain" => {
                let d = val
                    .trim_start_matches('.')
                    .trim_end_matches('.')
                    .to_ascii_lowercase();
                if d.is_empty() {
                    continue;
                }
                if !is_ip(&host) && is_public_suffix(&d) {
                    // RFC 6265 5.3: a suffix is refused, unless it is the host itself,
                    // which keeps the cookie host-only.
                    if d == host {
                        continue;
                    }
                    return None;
                }
                let covers = if is_ip(&host) {
                    d == host
                } else {
                    domain_match(&host, &d)
                };
                if !covers {
                    return None;
                }
                c.domain = d;
                c.host_only = false;
            }
            "path" if val.starts_with('/') => c.path = val.into(),
            "expires" => expires = parse_http_date(&val.replace('-', " ")),
            "max-age" => max_age = val.parse::<i64>().ok(),
            "secure" => c.secure = true,
            "httponly" => c.http_only = true,
            "samesite" => {
                c.same_site = match val.to_ascii_lowercase().as_str() {
                    "strict" => SameSite::Strict,
                    "lax" => SameSite::Lax,
                    "none" => SameSite::None,
                    _ => SameSite::Unset,
                }
            }
            _ => {}
        }
    }
    if c.secure && !https {
        return None;
    }
    // RFC 6265bis 5.6, step 18: `SameSite=None` only with `Secure`.
    if c.same_site == SameSite::None && !c.secure {
        return None;
    }
    // Max-Age wins over Expires.
    if now >= CLOCK_SET {
        c.expires = match max_age {
            Some(s) if s <= 0 => Some(0),
            Some(s) => Some(now.saturating_add(s as u64)),
            None => expires,
        };
    }
    Some(c)
}

#[derive(Default)]
pub(crate) struct Jar {
    /// Oldest first.
    cookies: Vec<Cookie>,
    per_domain: usize,
    max_bytes: usize,
    /// A persistent cookie changed since the last [`take_dirty`](Self::take_dirty).
    dirty: bool,
}

impl Jar {
    pub fn new(per_domain: usize, max_bytes: usize) -> Self {
        Self {
            per_domain,
            max_bytes,
            ..Self::default()
        }
    }

    /// Take a cookie from a response to (or a script on) `url`: as [`set`](Self::set), but
    /// a non-secure origin leaves `Secure` cookies alone (RFC 6265bis 5.6, step 16): it cannot
    /// replace one with its name whose domain and path overlap the new cookie's.
    pub fn set_from(&mut self, cookie: Cookie, url: &Url, now: u64) {
        if url.scheme() != "https"
            && self.cookies.iter().any(|o| {
                o.secure
                    && o.name == cookie.name
                    && (domain_match(&cookie.domain, &o.domain)
                        || domain_match(&o.domain, &cookie.domain))
                    && path_match(&cookie.path, &o.path)
            })
        {
            return;
        }
        self.set(cookie, now);
    }

    /// Take a cookie from a response, replacing one with the same name, domain and path;
    /// an expired one deletes. Evicts the oldest cookies over the limits.
    pub fn set(&mut self, cookie: Cookie, now: u64) {
        let domain = cookie.domain.clone();
        let persistent = cookie.expires.is_some();
        if let Some(i) = self.cookies.iter().position(|c| c.same_key(&cookie)) {
            self.dirty |= self.cookies[i].expires.is_some();
            if cookie.expired(now) {
                self.cookies.remove(i);
                return;
            }
            self.cookies[i] = cookie;
        } else if cookie.expired(now) {
            return;
        } else {
            self.cookies.push(cookie);
        }
        self.dirty |= persistent;
        self.purge(now);
        while self.cookies.iter().filter(|c| c.domain == domain).count() > self.per_domain {
            self.evict(|c| c.domain == domain);
        }
        while self.cookies.iter().map(Cookie::bytes).sum::<usize>() > self.max_bytes {
            self.evict(|_| true);
        }
    }

    fn evict(&mut self, pick: impl Fn(&Cookie) -> bool) {
        if let Some(i) = self.cookies.iter().position(pick) {
            self.dirty |= self.cookies[i].expires.is_some();
            self.cookies.remove(i);
        }
    }

    fn purge(&mut self, now: u64) {
        let before = self.cookies.len();
        self.cookies.retain(|c| !c.expired(now));
        // Only persistent cookies expire.
        self.dirty |= self.cookies.len() != before;
    }

    /// The `Cookie` header value for a request to `url`, if any cookie applies. Longer
    /// paths come first, then older cookies. Without `same_site` (a cross-site request by a
    /// page) `Lax` and `Strict` cookies are left out.
    pub fn header(&mut self, url: &Url, same_site: bool, now: u64) -> Option<String> {
        let pairs = self.pairs(url, now, |c| {
            same_site || !matches!(c.same_site, SameSite::Lax | SameSite::Strict)
        });
        (!pairs.is_empty()).then_some(pairs)
    }

    /// `document.cookie` of a page at `url`: the cookies its requests would carry, less the
    /// `HttpOnly` ones, as `a=1; b=2` (empty when none).
    pub fn script_cookies(&mut self, url: &Url, now: u64) -> String {
        self.pairs(url, now, |c| !c.http_only)
    }

    /// `document.cookie = line` on a page at `url`: one `Set-Cookie` line. A script cannot set
    /// an `HttpOnly` cookie, nor replace one (RFC 6265 5.3, step 10).
    pub fn set_from_script(&mut self, line: &str, url: &Url, now: u64) {
        let Some(c) = parse(line, url, now) else {
            return;
        };
        if c.http_only || self.cookies.iter().any(|o| o.http_only && o.same_key(&c)) {
            return;
        }
        self.set_from(c, url, now);
    }

    /// `name=value` of the cookies for `url` that `keep` accepts, joined by `; `: longer paths
    /// first, then older cookies.
    fn pairs(&mut self, url: &Url, now: u64, keep: impl Fn(&Cookie) -> bool) -> String {
        self.purge(now);
        let Some(host) = host_of(url) else {
            return String::new();
        };
        let https = url.scheme() == "https";
        let mut hits: Vec<&Cookie> = self
            .cookies
            .iter()
            .filter(|c| c.matches(&host, url.path(), https) && keep(c))
            .collect();
        hits.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        let pairs: Vec<String> = hits
            .iter()
            .map(|c| format!("{}={}", c.name, c.value))
            .collect();
        pairs.join("; ")
    }

    /// Whether the persisted form is out of date. Reading clears it.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// The persistent cookies as text, one per line behind a magic line.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = format!("{MAGIC}\n");
        for c in self.cookies.iter().filter(|c| c.expires.is_some()) {
            let ss = match c.same_site {
                SameSite::Unset => 0,
                SameSite::None => 1,
                SameSite::Lax => 2,
                SameSite::Strict => 3,
            };
            out += &format!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{ss}\t{}\t{}\n",
                c.domain,
                u8::from(c.host_only),
                c.path,
                c.expires.unwrap_or(0),
                u8::from(c.secure),
                u8::from(c.http_only),
                c.name,
                c.value
            );
        }
        out.into_bytes()
    }

    /// Replace the jar by the persisted `data`; an unreadable file or line is skipped.
    pub fn load(&mut self, data: &[u8], now: u64) {
        self.cookies.clear();
        self.dirty = false;
        let Ok(text) = std::str::from_utf8(data) else {
            return;
        };
        let mut lines = text.lines();
        if lines.next() != Some(MAGIC) {
            return;
        }
        for line in lines {
            let f: Vec<&str> = line.split('\t').collect();
            let [
                domain,
                host_only,
                path,
                expires,
                secure,
                http_only,
                ss,
                name,
                value,
            ] = f[..]
            else {
                continue;
            };
            let Ok(expires) = expires.parse() else {
                continue;
            };
            let c = Cookie {
                name: name.into(),
                value: value.into(),
                domain: domain.into(),
                host_only: host_only == "1",
                path: path.into(),
                expires: Some(expires),
                secure: secure == "1",
                http_only: http_only == "1",
                same_site: match ss {
                    "1" => SameSite::None,
                    "2" => SameSite::Lax,
                    "3" => SameSite::Strict,
                    _ => SameSite::Unset,
                },
            };
            if !c.expired(now) && c.bytes() <= self.max_bytes {
                self.cookies.push(c);
            }
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.cookies.len()
    }
}

#[cfg(test)]
mod rule_tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn same_site_none_needs_secure() {
        let u = url("https://a.test/");
        assert!(parse("a=1; SameSite=None", &u, 0).is_none());
        assert!(parse("a=1; SameSite=None; Secure", &u, 0).is_some());
    }

    #[test]
    fn a_non_secure_origin_leaves_secure_cookies_alone() {
        let mut jar = Jar::new(10, 10_000);
        jar.set_from_script("s=secure; Secure", &url("https://a.test/"), 0);
        // The same name from http (header or script) does not replace it, nor shadow it.
        jar.set_from_script("s=plain", &url("http://a.test/"), 0);
        let c = parse("s=header", &url("http://a.test/"), 0).unwrap();
        jar.set_from(c, &url("http://a.test/"), 0);
        jar.set_from_script("t=ok", &url("http://a.test/"), 0);
        assert_eq!(
            jar.script_cookies(&url("https://a.test/"), 0),
            "s=secure; t=ok"
        );
        // From https it may.
        jar.set_from_script("s=new; Secure", &url("https://a.test/"), 0);
        assert_eq!(
            jar.script_cookies(&url("https://a.test/"), 0),
            "s=new; t=ok"
        );
    }
}
