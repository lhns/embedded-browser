//! HTTP cache over a [`BlobStore`], layered on the [`Net`] seam (ADR 0010).
//!
//! [`CacheNet`] wraps the host's `Net` for the duration of one engine call. The engine
//! sees an ordinary `Net`; a fresh stored copy completes without touching the network, a
//! stale one with a validator becomes a conditional request, and `304` is answered with the
//! stored body.
//!
//! What is cached: `GET` of `http(s)` URLs without an `Authorization` header, status 200,
//! body within the request's `max_bytes` (decoded: the cache sits above `wire.rs`, so
//! it stores the decoded body), no `Cache-Control: no-store`, no `Vary: Cookie` or `Vary: *`.
//!
//! `Vary`: a URL maps to one copy, stored with the value each header named in the response's
//! `Vary` had on the request that fetched it (absent recorded as absent). A request whose value
//! differs is a full miss: no validators are sent (a `304` would bless the other variant), no
//! stored copy answers it, stale or on a network failure. So a variant chosen by `Accept`,
//! a client hint or the user agent is never served to a request that would have got another,
//! for instance after a firmware update changes what the core sends. The values compared are
//! those on the wire: the request's own headers, plus the `User-Agent` and `Accept` [`WireNet`]
//! adds when the request has none ([`Cache::user_agent`], `*/*`). `Accept-Encoding` is not compared: the body is stored decoded, so
//! any coding the server picked gives the same bytes here. `Cookie` is not stored at all
//! (above). A header the layers below add must be known here (`wire_value`); the test
//! `wire_adds_only_headers_the_cache_compares` checks it.
//!
//! What is stored is the response body as the server sent it, content coding removed, never
//! anything derived from it: images are stored encoded, as received, and decoded or scaled
//! pixels (reduced JPEG, WebP, PNG and GIF decodes, the size a `srcset` selection asked for) are
//! never written. That keeps every rule that turns bytes into pixels (decoder, scale, selection)
//! free to change without leaving stale data. Different `srcset` candidates are different
//! URLs, so different entries. A future cache of decoded pixels must key on the URL, the
//! entry's validator (`ETag` or `Last-Modified`), the target size and the decoder's version,
//! so that none of them can serve another's pixels; test `no_decoded_pixels_are_stored`
//! and `a_cached_image_is_reduced_for_each_load` guard today's rule.
//!
//! Freshness: `max-age` from `Cache-Control`, else `Expires`; `no-cache` or neither means
//! stale at once (revalidated when the response had an `ETag` or `Last-Modified`, else
//! fetched again). A request with [`Request::allow_stale`] (back) takes any stored copy.
//! A request that fails with [`NetError::Failed`] (no connection; not a size, scheme,
//! redirect or decode error, where the server did answer) is answered with the stored copy if there is
//! one, marked [`Response::stale`]; a `no-store` response removed its entry, so such a page
//! is never served this way. That copy is checked against the request when the failure comes
//! back, as when it was sent: another variant may have been stored meanwhile. A `304` whose
//! copy is gone (or replaced) is answered by sending the request once more without validators.
//! Fresh needs a wall clock past 2020, so a device that has not set its time revalidates.
//!
//! Redirects: the wire layer below follows them, so the cache sees the request and the final
//! response, not the hops (their `Vary`, or a `302` that sends elsewhere next time). A response
//! that came through redirects is stored under its final URL. The URL asked for keeps a
//! redirect record (a header with no body, never fresh): online it asks the network again;
//! on a failure or with `allow_stale` (offline boot of a start page that redirects, `back`)
//! it finds the final URL's copy, through the same variant and refusal checks. A redirect that
//! now ends in an error drops the URL's record or old copy. A URL whose response URL differs
//! only in its `#fragment` (adapters drop it) is no redirect. A body stored already as it is
//! is not written again. List headers (`Cache-Control`, `Vary`) count on every line they come
//! on, and the first `max-age` wins (one that does not parse makes the response stale).
//!
//! Store layout: the key is `{fnv1a64(url):016x}`, and each entry is two blobs so a body
//! is stored and read without a second copy and a stale check reads only the header:
//! - `{key}.b`: the body bytes.
//! - `{key}.h`: the header, little endian: magic `EBC` and version 2, `fetched` u64 and
//!   `fresh_until` u64 (unix seconds), `body_len` u32, then five strings, each a u16
//!   length and UTF-8 bytes: the request URL (checked against hash collisions), the final
//!   URL after redirects, the content type, the `ETag` and `Last-Modified` validators
//!   joined by a newline, and the varied request headers, one a line: `name` (absent) or
//!   `name:value`, names in lower case. An empty string is absent.
//!
//! The header is written after the body, and an entry whose body is missing or has the
//! wrong length is a miss and is removed. A header of another version (version 1 stored
//! no `Vary` values) is a miss, and the next response replaces it.

use std::collections::{HashMap, VecDeque};

use crate::blob::{BlobStore, Class};
use crate::net::{
    Message, Method, Net, NetError, ReqId, Request, Response, StreamEvent, StreamKind, header,
    is_http,
};

const MAGIC: &[u8; 4] = b"EBC\x02";
/// Unix seconds of 2020-01-01: an earlier clock is taken as not set (here and by the
/// cookie jar).
pub(crate) const CLOCK_SET: u64 = 1_577_836_800;
/// Ids of requests answered locally count down from here, away from the host `Net`'s.
const LOCAL_BASE: u64 = u64::MAX;

type Completion = (ReqId, Result<Response, NetError>);

/// Unix seconds now, the default clock of the cache and the wire layer.
pub(crate) fn wall_clock() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// State that outlives one engine call.
pub(crate) struct Cache {
    local: VecDeque<Completion>,
    next_local: u64,
    /// Requests sent to the host `Net` that may be stored when they complete.
    pending: HashMap<ReqId, Pending>,
    pub(crate) now: fn() -> u64,
    /// [`Config::user_agent`](crate::Config::user_agent): the `User-Agent` [`WireNet`](crate::wire::WireNet)
    /// adds below the cache, for `Vary: User-Agent`.
    pub(crate) user_agent: String,
}

struct Pending {
    /// The request as the caller made it (no validators): its URL, limit and headers (for the
    /// values a response varies on), its initiator and flags (for the refusal checks), and
    /// what is sent again when a 304's copy is gone.
    request: Request,
    /// The id the caller holds: the host id of the first send, also after a resend.
    caller: ReqId,
    /// The validators the request carried (`ETag`, `Last-Modified`), so a 304 is for us: for
    /// the stored copy they came from, which is checked again when it arrives.
    conditional: Option<(String, String)>,
    /// The stored copy may not answer it (see `fetch`): no stale copy either.
    no_copy: bool,
    /// Sent again without validators after a 304 whose copy was gone: another 304 is a
    /// failure, not an empty success.
    resent: bool,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            local: VecDeque::new(),
            next_local: 0,
            pending: HashMap::new(),
            now: wall_clock,
            user_agent: crate::DEFAULT_USER_AGENT.into(),
        }
    }
}

pub(crate) struct CacheNet<'a, N: Net, S: BlobStore> {
    pub cache: &'a mut Cache,
    pub net: &'a mut N,
    pub store: &'a mut S,
}

struct Head {
    url: String,
    final_url: String,
    content_type: String,
    etag: String,
    last_modified: String,
    fetched: u64,
    fresh_until: u64,
    body_len: u32,
    /// The request headers the response varied on, with their values (`None`: absent).
    vary: Vec<(String, Option<String>)>,
}

impl Head {
    fn strings(&self) -> [String; 5] {
        let vary: Vec<String> = self
            .vary
            .iter()
            .map(|(name, value)| match value {
                Some(v) => format!("{name}:{v}"),
                None => name.clone(),
            })
            .collect();
        [
            self.url.clone(),
            self.final_url.clone(),
            self.content_type.clone(),
            format!("{}\n{}", self.etag, self.last_modified),
            vary.join("\n"),
        ]
    }

    fn fits(&self) -> bool {
        self.strings()
            .iter()
            .all(|s| s.len() <= usize::from(u16::MAX))
    }

    fn encode(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.extend(self.fetched.to_le_bytes());
        out.extend(self.fresh_until.to_le_bytes());
        out.extend(self.body_len.to_le_bytes());
        for s in self.strings() {
            out.extend((s.len() as u16).to_le_bytes());
            out.extend(s.as_bytes());
        }
        out
    }

    fn decode(mut b: &[u8]) -> Option<Self> {
        fn take<'b>(b: &mut &'b [u8], n: usize) -> Option<&'b [u8]> {
            let (head, rest) = b.split_at_checked(n)?;
            *b = rest;
            Some(head)
        }
        fn string(b: &mut &[u8]) -> Option<String> {
            let n = u16::from_le_bytes(take(b, 2)?.try_into().ok()?);
            String::from_utf8(take(b, n.into())?.to_vec()).ok()
        }
        if take(&mut b, 4)? != MAGIC {
            return None;
        }
        let fetched = u64::from_le_bytes(take(&mut b, 8)?.try_into().ok()?);
        let fresh_until = u64::from_le_bytes(take(&mut b, 8)?.try_into().ok()?);
        let body_len = u32::from_le_bytes(take(&mut b, 4)?.try_into().ok()?);
        let url = string(&mut b)?;
        let final_url = string(&mut b)?;
        let content_type = string(&mut b)?;
        let validators = string(&mut b)?;
        let (etag, last_modified) = validators.split_once('\n')?;
        let vary = string(&mut b)?
            .lines()
            .map(|l| match l.split_once(':') {
                Some((name, value)) => (name.to_owned(), Some(value.to_owned())),
                None => (l.to_owned(), None),
            })
            .collect();
        Some(Self {
            url,
            final_url,
            content_type,
            etag: etag.to_owned(),
            last_modified: last_modified.to_owned(),
            fetched,
            fresh_until,
            body_len,
            vary,
        })
    }

    fn is_fresh(&self, now: u64) -> bool {
        now >= CLOCK_SET && now >= self.fetched && now < self.fresh_until
    }

    /// A redirect record: the URL asked for led to `final_url`, whose entry holds the copy.
    /// No body and never fresh: it only lets a failure or `allow_stale` find that copy.
    fn is_redirect(&self) -> bool {
        without_fragment(&self.final_url) != without_fragment(&self.url)
    }

    fn has_validator(&self) -> bool {
        !self.etag.is_empty() || !self.last_modified.is_empty()
    }
}

/// Every name or token of the response's `Vary` lines, trimmed (a list header may come as
/// several lines; each counts).
fn vary_tokens(r: &Response) -> impl Iterator<Item = &str> {
    r.headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case("vary"))
        .flat_map(|(_, v)| v.split(','))
        .map(str::trim)
}

/// The request headers a response varies on, lower case: `Vary`'s names less
/// `Accept-Encoding` (the body is stored decoded, the same whatever the coding).
fn varied_names(r: &Response) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in vary_tokens(r) {
        let name = name.to_ascii_lowercase();
        if !name.is_empty() && name != "accept-encoding" && !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// The value header `name` has on the wire for a request with `headers`: its own, joined
/// with `, ` when repeated, or the one the layers below add ([`Cache::user_agent`],
/// [`DEFAULT_ACCEPT`](crate::wire::DEFAULT_ACCEPT)).
fn wire_value(headers: &[(String, String)], name: &str, user_agent: &str) -> Option<String> {
    let own: Vec<&str> = headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim())
        .collect();
    if !own.is_empty() {
        return Some(own.join(", ").replace('\n', " "));
    }
    match name {
        "user-agent" => Some(user_agent.replace('\n', " ")),
        "accept" => Some(crate::wire::DEFAULT_ACCEPT.to_owned()),
        _ => None,
    }
}

/// `url` without its `#fragment`: adapters may drop it from the response's URL, which is
/// then no redirect.
fn without_fragment(url: &str) -> &str {
    url.split_once('#').map_or(url, |(u, _)| u)
}

fn key(url: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in url.bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

fn head_key(key: &str) -> String {
    format!("{key}.h")
}

fn body_key(key: &str) -> String {
    format!("{key}.b")
}

/// Every value of header `name`, repeated lines joined by `,` (a list header such as
/// `Cache-Control` or `Vary` may come as several lines; each counts).
fn all_values(r: &Response, name: &str) -> String {
    r.headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

/// Seconds a response stays fresh from `now`: `Some(0)` for `no-cache`, `None` when the
/// response says nothing.
fn lifetime(r: &Response, now: u64) -> Option<u64> {
    let mut max_age = None;
    let mut no_cache = false;
    for d in all_values(r, "cache-control").split(',') {
        let d = d.trim().to_ascii_lowercase();
        if d == "no-cache" {
            no_cache = true;
        } else if let Some(v) = d.strip_prefix("max-age=") {
            // The first counts; one that does not parse makes the response stale.
            if max_age.is_none() {
                max_age = Some(v.trim_matches('"').parse::<u64>().unwrap_or(0));
            }
        }
    }
    if no_cache {
        return Some(0);
    }
    max_age.or_else(|| {
        let expires = r.header("expires")?;
        Some(parse_http_date(expires).map_or(0, |t| t.saturating_sub(now)))
    })
}

fn no_store(r: &Response) -> bool {
    all_values(r, "cache-control")
        .split(',')
        .any(|d| d.trim().eq_ignore_ascii_case("no-store"))
        // The page depends on the cookies, and a URL has one copy here.
        || vary_tokens(r).any(|v| v == "*" || v.eq_ignore_ascii_case("cookie"))
}

/// Parse an IMF-fixdate (`Sun, 06 Nov 1994 08:49:37 GMT`) to unix seconds.
pub(crate) fn parse_http_date(s: &str) -> Option<u64> {
    let mut it = s.split_ascii_whitespace();
    it.next()?;
    let day: u64 = it.next()?.parse().ok()?;
    let name = it.next()?;
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|m| m.eq_ignore_ascii_case(name))? as u64
        + 1;
    let year: u64 = it.next()?.parse().ok()?;
    let mut hms = it.next()?.split(':').map(|v| v.parse::<u64>());
    let (h, m, sec) = (hms.next()?.ok()?, hms.next()?.ok()?, hms.next()?.ok()?);
    if year < 1970 || !(1..=31).contains(&day) {
        return None;
    }
    // Days from civil (Howard Hinnant), with years counted from March.
    let y = if month <= 2 { year - 1 } else { year };
    let era = y / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + h * 3600 + m * 60 + sec)
}

fn cacheable_request(r: &Request) -> bool {
    r.method == Method::Get && is_http(&r.url) && header(&r.headers, "authorization").is_none()
}

impl<N: Net, S: BlobStore> CacheNet<'_, N, S> {
    fn now(&self) -> u64 {
        (self.cache.now)()
    }

    fn load_head(&mut self, key: &str, url: &str) -> Option<Head> {
        let head = Head::decode(&self.store.get(&head_key(key))?)?;
        (head.url == url).then_some(head)
    }

    /// The body of the entry, or none (and the entry removed) when it is gone or damaged.
    fn load_body(&mut self, key: &str, head: &Head) -> Option<Vec<u8>> {
        let body = self
            .store
            .get(&body_key(key))
            .filter(|b| b.len() == head.body_len as usize);
        if body.is_none() {
            self.drop_entry(key);
        }
        body
    }

    fn drop_entry(&mut self, key: &str) {
        self.store.remove(&head_key(key));
        self.store.remove(&body_key(key));
    }

    fn local(&mut self, result: Result<Response, NetError>) -> ReqId {
        self.cache.next_local += 1;
        let id = ReqId(LOCAL_BASE - self.cache.next_local);
        self.cache.local.push_back((id, result));
        id
    }

    /// Whether the stored copy `head` may answer `request`: the same variant (every header
    /// its response varied on has the value it had), and a final URL the request may reach
    /// (a public page asking for a URL that once redirected to the private network).
    fn usable(&self, head: &Head, request: &Request) -> bool {
        let mut to = Request::get(head.final_url.clone(), 0);
        to.initiator.clone_from(&request.initiator);
        to.block_private = request.block_private;
        crate::wire::refusal(&to).is_none()
            && head.vary.iter().all(|(name, value)| {
                wire_value(&request.headers, name, &self.cache.user_agent) == *value
            })
    }

    /// The stored copy of `p`, if any, for a request that failed on the network. Checked
    /// again now: another variant may have been stored while the request was out.
    fn stale_copy(&mut self, p: &Pending) -> Option<Response> {
        if p.no_copy {
            return None;
        }
        let head = self.load_head(&key(&p.request.url), &p.request.url)?;
        let mut r = self.any_copy(head, &p.request)?;
        r.stale = true;
        Some(r)
    }

    /// The copy `head` gives `request` whatever its age (a failure, `allow_stale`): its own,
    /// or, for a redirect record, the final URL's entry. Either must be usable by `request`
    /// (the variant, and the final URL's refusal for its initiator: a public page that asks
    /// for a URL which once redirected to the private network gets nothing).
    fn any_copy(&mut self, head: Head, request: &Request) -> Option<Response> {
        let (key, head) = if head.is_redirect() {
            // A same-origin request (every script's) that the wire would refuse to follow
            // there online gets no copy from there offline either.
            if request.same_origin && !crate::dom::same_origin_str(&request.url, &head.final_url) {
                return None;
            }
            let to = key(&head.final_url);
            let target = self
                .load_head(&to, &head.final_url)
                .filter(|t| !t.is_redirect())?;
            (to, target)
        } else {
            (key(&head.url), head)
        };
        if !self.usable(&head, request) {
            return None;
        }
        let body = self
            .load_body(&key, &head)
            .filter(|b| b.len() <= request.max_bytes)?;
        Some(Self::served(&head, body))
    }

    fn served(head: &Head, body: Vec<u8>) -> Response {
        let mut r = Response::new(head.final_url.clone(), 200, body);
        if !head.content_type.is_empty() {
            r.content_type = Some(head.content_type.clone());
        }
        r
    }

    /// A 200 from the network: keep it unless it says `no-store` or is over the limit.
    ///
    /// A response that came through redirects is stored under its final URL: the hops are
    /// not seen here (their `Vary`, or a `302` that sends elsewhere next time), so the URL
    /// asked for keeps only a redirect record, which is never fresh: online it asks the
    /// network again, offline or on `back` it finds the final URL's copy.
    fn store_response(&mut self, p: &Pending, r: &Response) {
        let redirected = without_fragment(&r.url) != without_fragment(&p.request.url);
        let url = if redirected { &r.url } else { &p.request.url };
        let slot = key(url);
        // A cut body would later be served as the whole page.
        if no_store(r) || r.truncated || !crate::net::is_http(url) {
            if redirected {
                self.drop_entry(&key(&p.request.url));
            }
            return self.drop_entry(&slot);
        }
        let now = self.now();
        let head = Head {
            url: url.clone(),
            final_url: r.url.clone(),
            content_type: r.content_type.clone().unwrap_or_default(),
            etag: r.header("etag").unwrap_or("").replace('\n', " "),
            last_modified: r.header("last-modified").unwrap_or("").replace('\n', " "),
            fetched: now,
            fresh_until: now.saturating_add(lifetime(r, now).unwrap_or(0)),
            body_len: r.body.len() as u32,
            vary: varied_names(r)
                .into_iter()
                .map(|name| {
                    let value = wire_value(&p.request.headers, &name, &self.cache.user_agent);
                    (name, value)
                })
                .collect(),
        };
        if r.body.len() > p.request.max_bytes
            || u32::try_from(r.body.len()).is_err()
            || !head.fits()
        {
            // Not stored: nor is a record pointing at it (an older copy there is not this).
            if redirected {
                self.drop_entry(&key(&p.request.url));
            }
            return;
        }
        if redirected {
            self.store_redirect(&p.request.url, &r.url);
        }
        // A body already stored as it is (a redirect target fetched again, a revalidation
        // without validators) is not written again: flash wears.
        let same = self
            .load_head(&slot, url)
            .filter(|old| !old.is_redirect() && old.body_len == head.body_len)
            .and_then(|_| self.store.get(&body_key(&slot)))
            .is_some_and(|b| b == r.body);
        if !same {
            self.store.put(&body_key(&slot), &r.body, Class::Cache);
        }
        self.store
            .put(&head_key(&slot), &head.encode(), Class::Cache);
    }

    /// The redirect record of `from` (to `to`), replacing any copy `from` had. Not written
    /// again when it is there already.
    fn store_redirect(&mut self, from: &str, to: &str) {
        let key = key(from);
        if self
            .load_head(&key, from)
            .is_some_and(|h| h.is_redirect() && h.final_url == to)
        {
            return;
        }
        self.drop_entry(&key);
        let head = Head {
            url: from.to_owned(),
            final_url: to.to_owned(),
            content_type: String::new(),
            etag: String::new(),
            last_modified: String::new(),
            fetched: self.now(),
            fresh_until: 0,
            body_len: 0,
            vary: Vec::new(),
        };
        if head.fits() {
            self.store
                .put(&head_key(&key), &head.encode(), Class::Cache);
        }
    }

    /// A 304 for a conditional request: the stored copy is current again. `None` when that
    /// copy is gone (removed, evicted, or replaced by another variant while the request was
    /// out): the caller sends the request again without validators.
    fn revalidated(&mut self, p: &Pending, r: &Response) -> Option<Result<Response, NetError>> {
        let url = &p.request.url;
        // A 304 at the end of redirects is about another URL's copy.
        if without_fragment(&r.url) != without_fragment(url) {
            return None;
        }
        let key = key(url);
        let mut head = self.load_head(&key, url).filter(|h| {
            !h.is_redirect()
                && p.conditional.as_ref() == Some(&(h.etag.clone(), h.last_modified.clone()))
                && self.usable(h, &p.request)
        })?;
        let body = self.load_body(&key, &head)?;
        let now = self.now();
        let old = head.fresh_until.saturating_sub(head.fetched);
        head.fetched = now;
        head.fresh_until = now.saturating_add(lifetime(r, now).unwrap_or(old));
        if let Some(etag) = r.header("etag") {
            head.etag = etag.replace('\n', " ");
        }
        if head.fits() {
            self.store
                .put(&head_key(&key), &head.encode(), Class::Cache);
        }
        if body.len() > p.request.max_bytes {
            return Some(Err(NetError::TooLarge));
        }
        Some(Ok(Self::served(&head, body)))
    }
}

impl<N: Net, S: BlobStore> Net for CacheNet<'_, N, S> {
    fn fetch(&mut self, mut request: Request) -> ReqId {
        // A request the wire layer refuses is not answered from the store either.
        if !self.store.enabled()
            || !cacheable_request(&request)
            || crate::wire::refusal(&request).is_some()
        {
            return self.net.fetch(request);
        }
        let key = key(&request.url);
        let mut conditional = None;
        // A copy this request may not have (another variant, a refused final URL) is as if
        // nothing were stored.
        let original = request.clone();
        let head = self.load_head(&key, &request.url);
        // A redirect record is never fresh: online the request goes out (the redirect may
        // have moved); `back` takes the final URL's copy.
        let head = match head {
            Some(h) if h.is_redirect() => {
                if request.allow_stale
                    && let Some(r) = self.any_copy(h, &original)
                {
                    return self.local(Ok(r));
                }
                None
            }
            head => head,
        };
        let no_copy = head.as_ref().is_some_and(|h| !self.usable(h, &original));
        if let Some(head) = head.filter(|_| !no_copy) {
            if request.allow_stale || head.is_fresh(self.now()) {
                if let Some(body) = self.load_body(&key, &head) {
                    let result = if body.len() > request.max_bytes {
                        Err(NetError::TooLarge)
                    } else {
                        Ok(Self::served(&head, body))
                    };
                    return self.local(result);
                }
            } else if head.has_validator() {
                if !head.etag.is_empty() {
                    request
                        .headers
                        .push(("If-None-Match".into(), head.etag.clone()));
                }
                if !head.last_modified.is_empty() {
                    request
                        .headers
                        .push(("If-Modified-Since".into(), head.last_modified.clone()));
                }
                conditional = Some((head.etag.clone(), head.last_modified.clone()));
            }
        }
        let id = self.net.fetch(request);
        let pending = Pending {
            request: original,
            caller: id,
            conditional,
            no_copy,
            resent: false,
        };
        self.cache.pending.insert(id, pending);
        id
    }

    fn poll(&mut self) -> Option<Completion> {
        loop {
            if let Some(done) = self.cache.local.pop_front() {
                return Some(done);
            }
            let (id, result) = self.net.poll()?;
            let Some(p) = self.cache.pending.remove(&id) else {
                return Some((id, result));
            };
            let result = match result {
                Ok(r) if r.status == 304 && p.resent => self.stale_copy(&p).ok_or_else(|| {
                    NetError::Failed("304 to a request sent without validators".into())
                }),
                Ok(r) if r.status == 304 && p.conditional.is_some() => {
                    match self.revalidated(&p, &r) {
                        Some(result) => result,
                        None => {
                            // The copy is gone: once more, without validators.
                            let again = self.net.fetch(p.request.clone());
                            let resend = Pending {
                                conditional: None,
                                resent: true,
                                ..p
                            };
                            self.cache.pending.insert(again, resend);
                            continue;
                        }
                    }
                }
                Ok(r) => {
                    if r.status == 200 {
                        self.store_response(&p, &r);
                    } else if without_fragment(&r.url) != without_fragment(&p.request.url) {
                        // A redirect that now ends in an error: the URL's old copy is not it.
                        self.drop_entry(&key(&p.request.url));
                    }
                    Ok(r)
                }
                Err(NetError::Failed(e)) => self.stale_copy(&p).ok_or(NetError::Failed(e)),
                e => e,
            };
            return Some((p.caller, result));
        }
    }

    fn cancel(&mut self, id: ReqId) {
        if id.0 >= LOCAL_BASE - self.cache.next_local {
            // Answered here; the host `Net` never saw the id.
            self.cache.local.retain(|(i, _)| *i != id);
        } else {
            // A resent request runs under another host id.
            let host = (self.cache.pending.iter())
                .find_map(|(host, p)| (p.caller == id).then_some(*host))
                .unwrap_or(id);
            self.cache.pending.remove(&host);
            self.net.cancel(host);
        }
    }

    // Streams bypass the cache.
    fn open(&mut self, request: Request, kind: StreamKind) -> Option<ReqId> {
        self.net.open(request, kind)
    }

    fn send(&mut self, id: ReqId, message: Message) {
        self.net.send(id, message);
    }

    fn close(&mut self, id: ReqId, code: u16) {
        self.net.close(id, code);
    }

    fn poll_stream(&mut self) -> Option<(ReqId, StreamEvent)> {
        self.net.poll_stream()
    }

    fn held_bytes(&self) -> usize {
        self.net.held_bytes() + crate::net::queued_bytes(self.cache.local.iter().map(|(_, r)| r))
    }
}

impl<N: Net + crate::wire::Jarred, S: BlobStore> crate::net::StoreNet for CacheNet<'_, N, S> {
    fn store(&mut self) -> &mut dyn BlobStore {
        self.store
    }

    fn jar(&mut self) -> Option<(&mut crate::cookies::Jar, u64)> {
        self.net.jar()
    }
}
