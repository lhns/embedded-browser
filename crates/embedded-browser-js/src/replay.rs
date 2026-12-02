//! A [`Net`] that replays a corpus item's `fixtures.json` (docs/js/j2-design.md section 9),
//! for the host's corpus and soak tests and for `tools/measure`. Nothing here touches a
//! socket; it is not part of the firmware (feature `replay`, tests).
//!
//! The fixture format is the one the M0 harness used (`harness/stub_dom.js`):
//! - `http`: `[pattern, body, content type, method]`, the first row whose pattern is a
//!   substring of the URL (and whose method, if given, matches) answers `200`; anything else
//!   is `404`;
//! - `ws`: `[pattern, reply]`: a `null` pattern is sent when the socket opens, any other
//!   when a sent message contains it (`$ID` in the reply becomes the message's `"id"`);
//! - `sse`: `[event, data]`, all sent when the stream opens.
//!
//! Files (the page, its scripts) are served by exact URL with [`Replayer::serve`]. Requests
//! complete on the next `poll`, as with `FixtureNet`.

use std::collections::{HashMap, HashSet, VecDeque};

use embedded_browser::{Message, Net, NetError, ReqId, Request, Response};
use embedded_browser::{StreamEvent, StreamKind};

type Completion = (ReqId, Result<Response, NetError>);

struct HttpRow {
    pattern: String,
    body: String,
    content_type: String,
    method: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Ws,
    Sse,
}

#[derive(Default)]
pub struct Replayer {
    /// The page's URL from the fixtures (`url`).
    pub url: String,
    http: Vec<HttpRow>,
    ws: Vec<(Option<String>, String)>,
    sse: Vec<(String, String)>,
    files: HashMap<String, (String, Vec<u8>)>,
    /// Files read when asked for, and cut at the request's `max_bytes` (what a cut document
    /// will be): `(content type, path)`.
    cut_files: HashMap<String, (String, String)>,
    next: u64,
    done: VecDeque<Completion>,
    events: VecDeque<(ReqId, StreamEvent)>,
    open: HashMap<ReqId, Kind>,
    hung: HashSet<ReqId>,
    /// While set, requests never complete and streams are refused (a network outage).
    pub outage: bool,
    /// Requests made, in order, since the last `clear` (`fetch` and `open`).
    pub requests: Vec<Request>,
    /// Messages sent on WebSockets.
    pub sent: Vec<(ReqId, Message)>,
    /// How many requests and opened streams there were in all.
    pub total: usize,
}

impl Replayer {
    /// A replayer for `fixtures` (the item's `fixtures.json`).
    pub fn new(fixtures: &str) -> Self {
        let json = Json::parse(fixtures).expect("fixtures.json parses");
        let text = |v: &Json| v.string().unwrap_or_default().to_owned();
        let mut r = Self {
            url: json.get("url").map(text).unwrap_or_default(),
            ..Self::default()
        };
        for row in json.get("http").map(Json::items).unwrap_or_default() {
            let c = row.items();
            r.http.push(HttpRow {
                pattern: text(&c[0]),
                body: text(&c[1]),
                content_type: c.get(2).map(text).unwrap_or_else(|| "text/plain".into()),
                method: c.get(3).and_then(|m| m.string()).map(str::to_owned),
            });
        }
        for row in json.get("ws").map(Json::items).unwrap_or_default() {
            let c = row.items();
            r.ws.push((c[0].string().map(str::to_owned), text(&c[1])));
        }
        for row in json.get("sse").map(Json::items).unwrap_or_default() {
            let c = row.items();
            r.sse.push((text(&c[0]), text(&c[1])));
        }
        r
    }

    /// Serve `body` at exactly `url` (the page, a script, a stylesheet).
    pub fn serve(&mut self, url: &str, content_type: &str, body: &[u8]) -> &mut Self {
        self.files
            .insert(url.to_owned(), (content_type.to_owned(), body.to_vec()));
        self
    }

    /// Whether anything waits to be delivered: a response or a stream event.
    pub fn pending(&self) -> bool {
        !self.done.is_empty() || !self.events.is_empty()
    }

    /// Serve the file at `path` at `url`, read on each request and cut at its `max_bytes`: a
    /// heavy page that is not held in memory between requests (`tools/measure`).
    pub fn serve_cut(&mut self, url: &str, content_type: &str, path: &str) -> &mut Self {
        self.cut_files
            .insert(url.to_owned(), (content_type.to_owned(), path.to_owned()));
        self
    }

    /// Streams open now.
    pub fn open_streams(&self) -> usize {
        self.open.len()
    }

    /// Requests that never complete (a hung server).
    pub fn hung(&self) -> usize {
        self.hung.len()
    }

    /// The requests that hung fail now, as a reset connection does when the network is back.
    pub fn fail_hung(&mut self) {
        for id in std::mem::take(&mut self.hung) {
            let e = NetError::Failed("connection reset".into());
            self.done.push_back((id, Err(e)));
        }
    }

    /// The server pushes its periodic messages again on every open stream: the SSE rows, and
    /// the WebSocket replies that are not the greeting.
    pub fn pulse(&mut self) {
        let open: Vec<_> = self.open.iter().map(|(&id, &k)| (id, k)).collect();
        for (id, kind) in open {
            match kind {
                Kind::Sse => self.sse_events(id),
                Kind::Ws => {
                    for (p, reply) in self.ws.clone() {
                        if p.is_some() {
                            let text = reply.replace("$ID", "1");
                            self.events
                                .push_back((id, StreamEvent::Message(Message::Text(text))));
                        }
                    }
                }
            }
        }
    }

    /// The server drops every stream (a WebSocket with 1006, an EventSource's body ends).
    pub fn drop_streams(&mut self) {
        for (id, kind) in std::mem::take(&mut self.open) {
            let e = match kind {
                Kind::Ws => StreamEvent::Closed(Ok(Some((1006, String::new())))),
                Kind::Sse => StreamEvent::Closed(Ok(None)),
            };
            self.events.retain(|(i, _)| *i != id);
            self.events.push_back((id, e));
        }
    }

    /// Forgets the requests and messages recorded so far.
    pub fn clear(&mut self) {
        self.requests.clear();
        self.sent.clear();
    }

    fn id(&mut self) -> ReqId {
        self.next += 1;
        ReqId(self.next)
    }

    fn sse_events(&mut self, id: ReqId) {
        for (event, data) in self.sse.clone() {
            let mut wire = format!("event: {event}\n");
            for line in data.split('\n') {
                wire.push_str(&format!("data: {line}\n"));
            }
            wire.push('\n');
            self.events
                .push_back((id, StreamEvent::Data(wire.into_bytes())));
        }
    }

    fn answer(&self, request: &Request) -> Response {
        let reply = |ct: &str, body: &[u8]| {
            let mut r = Response::new(request.url.clone(), 200, body.to_vec());
            r.headers = vec![("content-type".into(), ct.into())];
            r.content_type = Some(ct.into());
            r
        };
        if let Some((ct, body)) = self.files.get(&request.url) {
            return reply(ct, body);
        }
        if let Some((ct, path)) = self.cut_files.get(&request.url) {
            let mut body = std::fs::read(path).unwrap_or_default();
            body.truncate(request.max_bytes);
            return reply(ct, &body);
        }
        let m = request.method.as_str();
        let row = self.http.iter().find(|row| {
            (request.url.contains(&row.pattern)
                || request.url.contains(row.pattern.trim_start_matches('.')))
                && row.method.as_deref().is_none_or(|x| x == m)
        });
        match row {
            Some(row) => reply(&row.content_type, row.body.as_bytes()),
            None => Response::new(request.url.clone(), 404, b"not found".to_vec()),
        }
    }
}

impl Net for Replayer {
    fn fetch(&mut self, request: Request) -> ReqId {
        let id = self.id();
        self.total += 1;
        if self.outage {
            self.hung.insert(id);
        } else {
            let r = self.answer(&request);
            self.done.push_back((id, Ok(r)));
        }
        self.requests.push(request);
        id
    }

    fn poll(&mut self) -> Option<Completion> {
        self.done.pop_front()
    }

    fn cancel(&mut self, id: ReqId) {
        self.done.retain(|(i, _)| *i != id);
        self.hung.remove(&id);
    }

    fn open(&mut self, request: Request, kind: StreamKind) -> Option<ReqId> {
        let ws = matches!(kind, StreamKind::WebSocket { .. });
        if (ws && self.ws.is_empty()) || (!ws && self.sse.is_empty()) {
            return None;
        }
        let id = self.id();
        self.total += 1;
        self.requests.push(request);
        if self.outage {
            let e = NetError::Failed("outage".into());
            self.events.push_back((id, StreamEvent::Closed(Err(e))));
            return Some(id);
        }
        let status = if ws { 101 } else { 200 };
        let headers = if ws {
            Vec::new()
        } else {
            vec![("content-type".to_owned(), "text/event-stream".to_owned())]
        };
        let open = StreamEvent::Open {
            status,
            headers,
            protocol: None,
        };
        self.events.push_back((id, open));
        if ws {
            for (p, reply) in self.ws.clone() {
                if p.is_none() {
                    let m = Message::Text(reply);
                    self.events.push_back((id, StreamEvent::Message(m)));
                }
            }
        } else {
            self.sse_events(id);
        }
        self.open.insert(id, if ws { Kind::Ws } else { Kind::Sse });
        Some(id)
    }

    fn send(&mut self, id: ReqId, message: Message) {
        if self.open.get(&id) != Some(&Kind::Ws) {
            return;
        }
        if let Message::Text(text) = &message {
            let msg_id = text
                .split("\"id\":")
                .nth(1)
                .map(|s| {
                    s.trim_start()
                        .chars()
                        .take_while(char::is_ascii_digit)
                        .collect()
                })
                .unwrap_or_else(|| "0".to_owned());
            for (p, reply) in &self.ws {
                if p.as_deref().is_some_and(|p| text.contains(p)) {
                    let m = Message::Text(reply.replace("$ID", &msg_id));
                    self.events.push_back((id, StreamEvent::Message(m)));
                }
            }
        }
        self.sent.push((id, message));
    }

    fn close(&mut self, id: ReqId, code: u16) {
        let Some(kind) = self.open.remove(&id) else {
            return;
        };
        match kind {
            Kind::Ws => {
                let e = StreamEvent::Closed(Ok(Some((code, String::new()))));
                self.events.push_back((id, e));
            }
            Kind::Sse => self.events.retain(|(i, _)| *i != id),
        }
    }

    fn poll_stream(&mut self) -> Option<(ReqId, StreamEvent)> {
        self.events.pop_front()
    }
}

/// Just enough JSON for the fixtures: strings, `null`, arrays and objects.
enum Json {
    Null,
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    fn parse(src: &str) -> Option<Json> {
        let mut p = Parser {
            b: src.as_bytes(),
            i: 0,
        };
        p.value()
    }

    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(o) => o.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn items(&self) -> &[Json] {
        match self {
            Json::Arr(a) => a,
            _ => &[],
        }
    }

    fn string(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn ws(&mut self) {
        while self.b.get(self.i).is_some_and(u8::is_ascii_whitespace) {
            self.i += 1;
        }
    }

    fn eat(&mut self, c: u8) -> Option<()> {
        self.ws();
        (self.b.get(self.i) == Some(&c)).then(|| self.i += 1)
    }

    fn value(&mut self) -> Option<Json> {
        self.ws();
        match *self.b.get(self.i)? {
            b'"' => self.string().map(Json::Str),
            b'[' => {
                self.i += 1;
                let mut v = Vec::new();
                while self.eat(b']').is_none() {
                    v.push(self.value()?);
                    self.eat(b',');
                }
                Some(Json::Arr(v))
            }
            b'{' => {
                self.i += 1;
                let mut v = Vec::new();
                while self.eat(b'}').is_none() {
                    self.ws();
                    let k = self.string()?;
                    self.eat(b':')?;
                    v.push((k, self.value()?));
                    self.eat(b',');
                }
                Some(Json::Obj(v))
            }
            _ => {
                // `null`, or a number or boolean the fixtures do not use.
                let start = self.i;
                while self
                    .b
                    .get(self.i)
                    .is_some_and(|c| !b",]} \n\r\t".contains(c))
                {
                    self.i += 1;
                }
                (&self.b[start..self.i] == b"null").then_some(Json::Null)
            }
        }
    }

    fn string(&mut self) -> Option<String> {
        self.i += 1;
        let mut out = Vec::new();
        loop {
            let c = *self.b.get(self.i)?;
            self.i += 1;
            match c {
                b'"' => return String::from_utf8(out).ok(),
                b'\\' => {
                    let e = *self.b.get(self.i)?;
                    self.i += 1;
                    let ch = match e {
                        b'n' => '\n',
                        b't' => '\t',
                        b'r' => '\r',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'u' => {
                            let hex = std::str::from_utf8(self.b.get(self.i..self.i + 4)?).ok()?;
                            self.i += 4;
                            let mut cp = u32::from_str_radix(hex, 16).ok()?;
                            if (0xD800..0xDC00).contains(&cp)
                                && self.b.get(self.i..self.i + 2) == Some(b"\\u")
                            {
                                let lo = std::str::from_utf8(self.b.get(self.i + 2..self.i + 6)?)
                                    .ok()
                                    .and_then(|h| u32::from_str_radix(h, 16).ok())?;
                                self.i += 6;
                                cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                            }
                            char::from_u32(cp)?
                        }
                        other => other as char,
                    };
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
                c => out.push(c),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use embedded_browser::Method;

    use super::*;

    #[test]
    fn parses_the_fixtures_and_answers_by_pattern_and_method() {
        let fx = include_str!("../../../testpages/js/dashboard/fixtures.json");
        let mut r = Replayer::new(fx);
        assert_eq!(r.url, "http://panel.local:8123/");
        let mut post = Request::get("http://panel.local:8123/api/services/light/toggle", 100);
        post.method = Method::Post;
        let get = Request::get("http://panel.local:8123/api/services/light/toggle", 100);
        let (a, b) = (r.fetch(post), r.fetch(get));
        let (ida, ra) = r.poll().unwrap();
        let (idb, rb) = r.poll().unwrap();
        assert_eq!((ida, ra.unwrap().status), (a, 200));
        assert_eq!((idb, rb.unwrap().status), (b, 404));
    }

    #[test]
    fn websocket_greets_and_answers_with_the_message_id() {
        let fx = include_str!("../../../testpages/js/dashboard/fixtures.json");
        let mut r = Replayer::new(fx);
        let kind = StreamKind::WebSocket { protocols: vec![] };
        let ws = r
            .open(Request::get("ws://panel.local:8123/api/websocket", 0), kind)
            .unwrap();
        let mut seen = Vec::new();
        while let Some((_, e)) = r.poll_stream() {
            seen.push(e);
        }
        assert!(matches!(seen[0], StreamEvent::Open { status: 101, .. }));
        assert!(
            matches!(&seen[1], StreamEvent::Message(Message::Text(t)) if t.contains("auth_required"))
        );
        r.send(
            ws,
            Message::Text("{\"id\":7,\"type\":\"subscribe_events\"}".into()),
        );
        let mut replies = Vec::new();
        while let Some((_, StreamEvent::Message(Message::Text(t)))) = r.poll_stream() {
            replies.push(t);
        }
        assert_eq!(replies.len(), 2);
        assert!(
            replies[0].contains("\"id\":7,\"type\":\"result\""),
            "{replies:?}"
        );
    }

    #[test]
    fn sse_rows_become_event_stream_bytes() {
        let fx = include_str!("../../../testpages/js/esphome-v1/fixtures.json");
        let mut r = Replayer::new(fx);
        r.open(
            Request::get("http://livingroom.local/events", 0),
            StreamKind::EventSource,
        )
        .unwrap();
        let mut wire = String::new();
        while let Some((_, e)) = r.poll_stream() {
            if let StreamEvent::Data(d) = e {
                wire.push_str(&String::from_utf8(d).unwrap());
            }
        }
        assert!(
            wire.starts_with("event: ping\ndata: \n\nevent: log\n"),
            "{wire:?}"
        );
        // A multi-line log entry is several `data:` lines.
        assert!(wire.contains("data: second line"), "{wire:?}");
    }
}
