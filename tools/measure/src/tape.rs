//! A [`Net`] that replays a tape the simulator recorded (`EB_RECORD`,
//! `crates/embedded-browser-sim/src/record.rs`): a live site's HTTP responses and WebSocket
//! session, without the site (`ha-fit`, docs/js/ha-fit.md).
//!
//! - **HTTP:** by method and URL, the recorded responses in order (the last one again once
//!   they are used up); then by method and path without the query. Bodies stay on disk and are
//!   read per request, so the replayer holds only an index.
//! - **WebSocket:** a stream opens with what the server sent before the client's first
//!   message. A message the page sends is matched to a recorded one by its text with the
//!   `"id"` left out, else by its `"type"` alone (a time in the message); it gets the frames
//!   the server sent for the recorded message within [`LATE_MS`], with the recorded ids
//!   changed to the page's. Frames that came later (a subscription's events) wait for
//!   [`TapeNet::push`].
//! - Requests complete on the next `poll`, in order.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use embedded_browser::{Message, Net, NetError, ReqId, Request, Response, StreamEvent, StreamKind};

/// What the harness does to a recorded body before it is served.
pub type Rewrite = Box<dyn Fn(Vec<u8>) -> Vec<u8>>;

/// A recorded frame that came this long after its message, for a message that had a frame
/// before, is an event (a subscription's), not a reply.
pub const LATE_MS: u64 = 1_000;

#[derive(Clone, Copy)]
struct Span {
    off: u64,
    len: usize,
}

struct Frame {
    ms: u64,
    span: Span,
}

struct Sent {
    ms: u64,
    /// The text with its id left out, and its `"type"`.
    key: String,
    kind: String,
    id: Option<u64>,
    replies: Vec<Frame>,
    late: Vec<Frame>,
}

#[derive(Default)]
struct Recorded {
    url: String,
    greeting: Vec<Frame>,
    sent: Vec<Sent>,
}

struct Live {
    rec: usize,
    /// Recorded message index -> whether used.
    used: Vec<bool>,
    /// Recorded id -> the page's id.
    ids: HashMap<u64, u64>,
    /// Recorded messages matched, in order (for the late frames).
    matched: Vec<usize>,
}

/// How the replay went: what the page asked for that the tape did not have.
#[derive(Clone, Debug, Default)]
pub struct Misses {
    pub http: Vec<String>,
    pub ws_by_type: usize,
    pub ws_unknown: Vec<String>,
}

pub struct TapeNet {
    path: PathBuf,
    http: HashMap<(String, String), (Vec<Span>, usize)>,
    by_path: HashMap<(String, String), Span>,
    streams: Vec<Recorded>,
    live: HashMap<ReqId, Live>,
    next: u64,
    done: VecDeque<(ReqId, Result<Response, NetError>)>,
    events: VecDeque<(ReqId, StreamEvent)>,
    /// Served in place of the recorded body (harness files), by exact URL: content type, body.
    pub overrides: HashMap<String, (String, Vec<u8>)>,
    /// Applied to the recorded body of exactly this URL (a harness script in the page).
    pub rewrite: Option<(String, Rewrite)>,
    pub misses: Misses,
    /// Late frames delivered by `push` (by tape offset).
    pushed: HashSet<u64>,
}

fn strip_query(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or(url)
}

/// The messages of a frame as byte ranges: the elements of a coalesced array
/// (`[{...},{...}]`), or the frame itself.
fn messages(text: &str) -> Vec<(usize, usize)> {
    let b = text.as_bytes();
    if b.first() != Some(&b'[') {
        return vec![(0, b.len())];
    }
    let (mut out, mut depth, mut start) = (Vec::new(), 0usize, 1usize);
    let (mut in_str, mut esc) = (false, false);
    for (i, &c) in b.iter().enumerate() {
        if in_str {
            match c {
                _ if esc => esc = false,
                b'\\' => esc = true,
                b'"' => in_str = false,
                _ => {}
            }
            continue;
        }
        match c {
            b'"' => in_str = true,
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                depth -= 1;
                if depth == 0 {
                    out.push((start, i));
                }
            }
            b',' if depth == 1 => {
                out.push((start, i));
                start = i + 1;
            }
            _ => {}
        }
    }
    out.retain(|(a, e)| e > a);
    out
}

/// A message's id: leading `{"id":N` or trailing `,"id":N}` (as event messages put it).
fn message_id(one: &str) -> Option<u64> {
    if let Some(rest) = one.strip_prefix("{\"id\":") {
        let d: String = rest.chars().take_while(char::is_ascii_digit).collect();
        return d.parse().ok();
    }
    trailing_id(one).map(|(_, id)| id)
}

/// A single message's trailing `"id":N}`: where N starts, and N.
fn trailing_id(text: &str) -> Option<(usize, u64)> {
    let body = text.strip_suffix('}')?;
    let digits = body.len() - body.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let start = body.len() - digits;
    body[..start].ends_with(",\"id\":").then_some(())?;
    Some((start, body[start..].parse().ok()?))
}

/// The text with its first `"id":N` replaced, and its first `"type"` value.
fn key_of(text: &str) -> (String, String, Option<u64>) {
    let mut key = text.to_owned();
    let mut id = None;
    if let Some(i) = text.find("\"id\":") {
        let rest = &text[i + 5..];
        let n = rest.chars().take_while(char::is_ascii_digit).count();
        if n > 0 {
            id = rest[..n].parse().ok();
            key = format!("{}\"id\":#{}", &text[..i], &rest[n..]);
        }
    }
    let kind = text
        .split("\"type\":\"")
        .nth(1)
        .and_then(|s| s.split('"').next())
        .unwrap_or("")
        .to_owned();
    (key, kind, id)
}

/// `{"id":R,` with R a recorded id becomes the page's id, wherever a message starts.
fn map_ids(text: &str, ids: &HashMap<u64, u64>) -> String {
    let pat = "{\"id\":";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find(pat) {
        out.push_str(&rest[..i + pat.len()]);
        rest = &rest[i + pat.len()..];
        let n = rest.chars().take_while(char::is_ascii_digit).count();
        let mapped = rest[..n]
            .parse::<u64>()
            .ok()
            .filter(|_| rest[n..].starts_with(','))
            .and_then(|r| ids.get(&r));
        match mapped {
            Some(live) => out.push_str(&live.to_string()),
            None => out.push_str(&rest[..n]),
        }
        rest = &rest[n..];
    }
    out.push_str(rest);
    if !out.starts_with('[')
        && let Some((at, r)) = trailing_id(&out)
        && let Some(live) = ids.get(&r)
    {
        out = format!("{}{live}}}", &out[..at]);
    }
    out
}

impl TapeNet {
    pub fn open(path: &Path) -> std::io::Result<Self> {
        let mut r = BufReader::new(File::open(path)?);
        let mut net = Self {
            path: path.to_owned(),
            http: HashMap::new(),
            by_path: HashMap::new(),
            streams: Vec::new(),
            live: HashMap::new(),
            next: 0,
            done: VecDeque::new(),
            events: VecDeque::new(),
            overrides: HashMap::new(),
            rewrite: None,
            misses: Misses::default(),
            pushed: HashSet::new(),
        };
        // Recorded stream id -> index in `streams`.
        let mut by_id: HashMap<u64, usize> = HashMap::new();
        // (stream, message id) that had a frame.
        let mut seen: HashSet<(usize, u64)> = HashSet::new();
        let mut off = 0u64;
        let mut line = String::new();
        loop {
            line.clear();
            let n = r.read_line(&mut line)?;
            if n == 0 {
                break;
            }
            off += n as u64;
            let mut f = line.trim_end_matches('\n').splitn(5, ' ');
            let kind = f.next().unwrap_or("").to_owned();
            let ms: u64 = f.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            let id: u64 = f.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            let len: usize = f.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            let meta = f.next().unwrap_or("").to_owned();
            let span = Span { off, len };
            let text = if kind == "send" || kind == "recv" {
                let mut b = vec![0; len];
                r.read_exact(&mut b)?;
                r.read_exact(&mut [0])?;
                Some(String::from_utf8_lossy(&b).into_owned())
            } else {
                r.seek_relative(len as i64 + 1)?;
                None
            };
            off += len as u64 + 1;
            match kind.as_str() {
                "http" => {
                    let mut m = meta.splitn(3, ' ');
                    let (_status, method, url) = (m.next(), m.next(), m.next());
                    let (Some(method), Some(url)) = (method, url) else {
                        continue;
                    };
                    let k = (method.to_owned(), url.to_owned());
                    net.http.entry(k).or_default().0.push(span);
                    net.by_path
                        .entry((method.to_owned(), strip_query(url).to_owned()))
                        .or_insert(span);
                }
                "open" => {
                    by_id.insert(id, net.streams.len());
                    net.streams.push(Recorded {
                        url: meta,
                        ..Recorded::default()
                    });
                }
                "send" => {
                    let Some(&s) = by_id.get(&id) else { continue };
                    let (key, kind, mid) = key_of(text.as_deref().unwrap_or(""));
                    net.streams[s].sent.push(Sent {
                        ms,
                        key,
                        kind,
                        id: mid,
                        replies: Vec::new(),
                        late: Vec::new(),
                    });
                }
                "recv" => {
                    let Some(&s) = by_id.get(&id) else { continue };
                    let st = &mut net.streams[s];
                    let text = text.as_deref().unwrap_or("");
                    // A coalesced frame is taken apart: each message goes with its own.
                    for (start, end) in messages(text) {
                        let one = &text[start..end];
                        let mid = message_id(one);
                        let frame = Frame {
                            ms,
                            span: Span {
                                off: span.off + start as u64,
                                len: end - start,
                            },
                        };
                        let owner = match mid {
                            Some(m) => st.sent.iter().rposition(|x| x.id == Some(m)),
                            None => st.sent.len().checked_sub(1),
                        };
                        // An event: its message had a frame before, and it came well after.
                        let late = owner.is_some_and(|i| {
                            mid.is_some_and(|m| !seen.insert((s, m)))
                                && ms.saturating_sub(st.sent[i].ms) > LATE_MS
                        });
                        match owner {
                            Some(i) if late => st.sent[i].late.push(frame),
                            Some(i) => st.sent[i].replies.push(frame),
                            None => st.greeting.push(frame),
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(net)
    }

    fn read(&self, span: Span) -> Vec<u8> {
        let mut f = File::open(&self.path).expect("tape");
        f.seek(SeekFrom::Start(span.off)).expect("seek");
        let mut b = vec![0; span.len];
        f.read_exact(&mut b).expect("read");
        b
    }

    fn text(&self, span: Span) -> String {
        String::from_utf8_lossy(&self.read(span)).into_owned()
    }

    fn response(&mut self, request: &Request) -> Response {
        if let Some((ct, body)) = self.overrides.get(&request.url) {
            let mut r = Response::new(request.url.clone(), 200, body.clone());
            r.content_type = Some(ct.clone());
            r.headers = vec![("content-type".into(), ct.clone())];
            return r;
        }
        let method = request.method.as_str().to_owned();
        let k = (method.clone(), request.url.clone());
        let span = match self.http.get_mut(&k) {
            Some((spans, used)) => {
                let s = spans[(*used).min(spans.len() - 1)];
                *used += 1;
                Some(s)
            }
            None => self
                .by_path
                .get(&(method, strip_query(&request.url).to_owned()))
                .copied(),
        };
        let Some(span) = span else {
            self.misses.http.push(request.url.clone());
            return Response::new(request.url.clone(), 404, b"not recorded".to_vec());
        };
        let payload = self.read(span);
        let split = payload
            .windows(2)
            .position(|w| w == b"\n\n")
            .map_or(0, |i| i + 1);
        let head = String::from_utf8_lossy(&payload[..split]).into_owned();
        let mut body = payload[(split + 1).min(payload.len())..].to_vec();
        let mut headers: Vec<(String, String)> = head
            .lines()
            .filter_map(|l| l.split_once(": "))
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
            .collect();
        if let Some((url, f)) = &self.rewrite
            && *url == request.url
        {
            // The harness changes the decoded text: drop the encoding and the length.
            body = f(decode(&headers, body));
            headers.retain(|(n, _)| {
                !n.eq_ignore_ascii_case("content-encoding")
                    && !n.eq_ignore_ascii_case("content-length")
            });
        }
        let ct = headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case("content-type"))
            .map(|(_, v)| v.clone());
        let mut r = Response::new(request.url.clone(), 200, body);
        r.content_type = ct;
        r.headers = headers;
        r
    }

    /// Delivers the late frames (subscription events) of the matched messages, in recorded
    /// order, up to and including the first that contains `marker`. Returns how many.
    pub fn push(&mut self, marker: &str) -> usize {
        let mut all: Vec<(u64, ReqId, Span)> = Vec::new();
        for (&id, live) in &self.live {
            let rec = &self.streams[live.rec];
            for &m in &live.matched {
                for f in &rec.sent[m].late {
                    all.push((f.ms, id, f.span));
                }
            }
        }
        all.sort_by_key(|(ms, _, s)| (*ms, s.off));
        all.dedup_by_key(|(_, _, s)| s.off);
        all.retain(|(_, _, s)| !self.pushed.contains(&s.off));
        let mut n = 0;
        for (_, id, span) in all {
            self.pushed.insert(span.off);
            let text = self.text(span);
            let hit = text.contains(marker);
            let ids = &self.live[&id].ids;
            let m = map_ids(&text, ids);
            self.events
                .push_back((id, StreamEvent::Message(Message::Text(m))));
            n += 1;
            if hit {
                break;
            }
        }
        n
    }

    /// Whether a response waits to be taken (stream events wait for the page, not counted).
    pub fn pending(&self) -> bool {
        !self.done.is_empty()
    }
}

fn decode(headers: &[(String, String)], body: Vec<u8>) -> Vec<u8> {
    use miniz_oxide::inflate::{decompress_to_vec, decompress_to_vec_zlib};
    let enc = headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("content-encoding"))
        .map(|(_, v)| v.to_ascii_lowercase());
    match enc.as_deref() {
        Some("deflate") => decompress_to_vec_zlib(&body)
            .or_else(|_| decompress_to_vec(&body))
            .unwrap_or(body),
        // A gzip member with no optional fields: a 10-byte header, the deflate data, 8 bytes.
        Some("gzip") if body.len() > 18 => {
            decompress_to_vec(&body[10..body.len() - 8]).unwrap_or(body)
        }
        _ => body,
    }
}

impl Net for TapeNet {
    fn fetch(&mut self, request: Request) -> ReqId {
        if std::env::var_os("HA_FIT_TRACE").is_some() {
            eprintln!("fetch {} {}", request.method.as_str(), request.url);
        }
        self.next += 1;
        let id = ReqId(self.next);
        let r = self.response(&request);
        self.done.push_back((id, Ok(r)));
        id
    }

    fn poll(&mut self) -> Option<(ReqId, Result<Response, NetError>)> {
        self.done.pop_front()
    }

    fn cancel(&mut self, id: ReqId) {
        self.done.retain(|(i, _)| *i != id);
    }

    fn open(&mut self, request: Request, kind: StreamKind) -> Option<ReqId> {
        if !matches!(kind, StreamKind::WebSocket { .. }) {
            return None;
        }
        let used: Vec<usize> = self.live.values().map(|l| l.rec).collect();
        let rec = (0..self.streams.len())
            .find(|i| self.streams[*i].url == request.url && !used.contains(i))
            .or_else(|| self.streams.iter().rposition(|s| s.url == request.url))?;
        self.next += 1;
        let id = ReqId(self.next);
        self.events.push_back((
            id,
            StreamEvent::Open {
                status: 101,
                headers: Vec::new(),
                protocol: None,
            },
        ));
        let greeting: Vec<Span> = self.streams[rec].greeting.iter().map(|f| f.span).collect();
        for span in greeting {
            let t = self.text(span);
            self.events
                .push_back((id, StreamEvent::Message(Message::Text(t))));
        }
        let n = self.streams[rec].sent.len();
        self.live.insert(
            id,
            Live {
                rec,
                used: vec![false; n],
                ids: HashMap::new(),
                matched: Vec::new(),
            },
        );
        Some(id)
    }

    fn send(&mut self, id: ReqId, message: Message) {
        let Message::Text(text) = message else { return };
        if std::env::var_os("HA_FIT_TRACE").is_some() {
            eprintln!("send {}", text.chars().take(150).collect::<String>());
        }
        let Some(live) = self.live.get(&id) else {
            return;
        };
        let rec = &self.streams[live.rec];
        let (key, kind, page_id) = key_of(&text);
        let unused = |i: &usize| !live.used[*i];
        let exact: Vec<usize> = (0..rec.sent.len())
            .filter(|&i| rec.sent[i].key == key)
            .collect();
        let pick = exact.iter().copied().find(unused).or(exact.last().copied());
        let pick = match pick {
            Some(p) => Some(p),
            None => {
                let typed: Vec<usize> = (0..rec.sent.len())
                    .filter(|&i| !kind.is_empty() && rec.sent[i].kind == kind)
                    .collect();
                let p = typed.iter().copied().find(unused).or(typed.last().copied());
                if p.is_some() {
                    self.misses.ws_by_type += 1;
                }
                p
            }
        };
        let Some(m) = pick else {
            self.misses
                .ws_unknown
                .push(text.chars().take(200).collect());
            if let Some(pid) = page_id {
                let reply = format!(
                    "{{\"id\":{pid},\"type\":\"result\",\"success\":false,\"error\":{{\"code\":\"unknown_command\",\"message\":\"not recorded\"}}}}"
                );
                self.events
                    .push_back((id, StreamEvent::Message(Message::Text(reply))));
            }
            return;
        };
        let spans: Vec<Span> = rec.sent[m].replies.iter().map(|f| f.span).collect();
        let rec_id = rec.sent[m].id;
        let live = self.live.get_mut(&id).expect("live");
        live.used[m] = true;
        live.matched.push(m);
        if let (Some(r), Some(p)) = (rec_id, page_id) {
            live.ids.insert(r, p);
        }
        let ids = live.ids.clone();
        for span in spans {
            let t = map_ids(&self.text(span), &ids);
            self.events
                .push_back((id, StreamEvent::Message(Message::Text(t))));
        }
    }

    fn close(&mut self, id: ReqId, code: u16) {
        if self.live.remove(&id).is_some() {
            self.events
                .push_back((id, StreamEvent::Closed(Ok(Some((code, String::new()))))));
        }
    }

    fn poll_stream(&mut self) -> Option<(ReqId, StreamEvent)> {
        self.events.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_left_out_of_keys_and_mapped_in_frames() {
        let (k, t, id) = key_of(r#"{"type":"subscribe_entities","id":7}"#);
        assert_eq!(k, r#"{"type":"subscribe_entities","id":#}"#);
        assert_eq!((t.as_str(), id), ("subscribe_entities", Some(7)));
        let ids = HashMap::from([(7, 12)]);
        assert_eq!(
            map_ids(
                r#"[{"id":7,"type":"result"},{"id":7,"type":"event","x":{"id":7}}]"#,
                &ids
            ),
            r#"[{"id":12,"type":"result"},{"id":12,"type":"event","x":{"id":7}}]"#
        );
        let frame = r#"[{"id":3,"type":"x","s":"a,}]"},{"id":4,"type":"y"}]"#;
        let parts: Vec<&str> = messages(frame)
            .into_iter()
            .map(|(a, e)| &frame[a..e])
            .collect();
        assert_eq!(
            parts,
            [
                r#"{"id":3,"type":"x","s":"a,}]"}"#,
                r#"{"id":4,"type":"y"}"#
            ]
        );
        assert_eq!(message_id(parts[1]), Some(4));
        assert_eq!(message_id(r#"{"type":"auth_ok"}"#), None);
        let event = r#"{"type":"event","event":{"c":{}},"id":7}"#;
        assert_eq!(message_id(event), Some(7));
        assert_eq!(
            map_ids(event, &ids),
            r#"{"type":"event","event":{"c":{}},"id":12}"#
        );
    }
}
