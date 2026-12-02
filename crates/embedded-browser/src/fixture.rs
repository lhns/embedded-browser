//! A [`Net`] that replays canned responses and streams, for tests of the core and of script
//! hosts (docs/js/j2-design.md section 9). Nothing here touches a socket or the file system.
//!
//! Requests complete on the next `poll`, in the order they were made. A URL nobody
//! registered answers `404`, like a server would; a stream nobody scripted is "unsupported"
//! (`open` returns `None`). Everything the net was asked to do is recorded in public fields,
//! so a test can assert on the request headers a layer added or the messages a script sent.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::net::{
    Message, Method, Net, NetError, ReqId, Request, Response, StreamEvent, StreamKind, header,
};

type Completion = (ReqId, Result<Response, NetError>);

enum Reply {
    Respond(Response),
    Fail(NetError),
    /// Never completes (for timeouts and cancels).
    Hang,
}

struct Script {
    events: Vec<StreamEvent>,
    /// Answer every sent message with the same one.
    echo: bool,
}

struct Open {
    kind: StreamKind,
    echo: bool,
}

#[derive(Default)]
pub struct FixtureNet {
    next: u64,
    /// `(method or any, url)` to its reply; the first match wins.
    replies: Vec<(Option<Method>, String, Reply)>,
    scripts: HashMap<String, Script>,
    done: VecDeque<Completion>,
    events: VecDeque<(ReqId, StreamEvent)>,
    open: HashMap<ReqId, Open>,
    hung: HashSet<ReqId>,
    /// Every request passed to `fetch` and `open`, in order.
    pub requests: Vec<Request>,
    /// Every `send` on a stream.
    pub sent: Vec<(ReqId, Message)>,
    /// Every `close` on a stream.
    pub closed: Vec<(ReqId, u16)>,
    /// Every `cancel`.
    pub cancelled: Vec<ReqId>,
}

fn response(url: &str, status: u16, headers: &[(&str, &str)], body: &[u8]) -> Response {
    let mut r = Response::new(url, status, body.to_vec());
    r.headers = headers
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    r.content_type = header(&r.headers, "content-type").map(str::to_owned);
    r
}

impl FixtureNet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Answer every method on `url` with this response. Headers are as an adapter returns
    /// them: repeat `set-cookie`, keep `content-encoding`.
    pub fn page(
        &mut self,
        url: &str,
        status: u16,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> &mut Self {
        let r = response(url, status, headers, body);
        self.replies.push((None, url.to_owned(), Reply::Respond(r)));
        self
    }

    /// As [`FixtureNet::page`], for one method only.
    pub fn on(
        &mut self,
        method: Method,
        url: &str,
        status: u16,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> &mut Self {
        let r = response(url, status, headers, body);
        self.replies
            .push((Some(method), url.to_owned(), Reply::Respond(r)));
        self
    }

    /// Fail `url` with `error`.
    pub fn fail(&mut self, url: &str, error: NetError) -> &mut Self {
        self.replies
            .push((None, url.to_owned(), Reply::Fail(error)));
        self
    }

    /// Never answer `url`.
    pub fn hang(&mut self, url: &str) -> &mut Self {
        self.replies.push((None, url.to_owned(), Reply::Hang));
        self
    }

    /// Deliver `events` (usually an `Open` first and perhaps a `Closed` last) to every stream
    /// opened on `url`.
    pub fn stream(&mut self, url: &str, events: Vec<StreamEvent>) -> &mut Self {
        self.scripts.insert(
            url.to_owned(),
            Script {
                events,
                echo: false,
            },
        );
        self
    }

    /// A WebSocket on `url` that opens with `101` and answers every message with itself.
    pub fn echo(&mut self, url: &str) -> &mut Self {
        let open = StreamEvent::Open {
            status: 101,
            headers: Vec::new(),
            protocol: None,
        };
        self.scripts.insert(
            url.to_owned(),
            Script {
                events: vec![open],
                echo: true,
            },
        );
        self
    }

    /// Deliver `event` on stream `id` after the ones already queued (a server pushing
    /// later).
    pub fn push(&mut self, id: ReqId, event: StreamEvent) {
        self.events.push_back((id, event));
    }

    /// Streams opened and not closed.
    pub fn open_streams(&self) -> usize {
        self.open.len()
    }

    fn id(&mut self) -> ReqId {
        self.next += 1;
        ReqId(self.next)
    }
}

impl Net for FixtureNet {
    fn fetch(&mut self, request: Request) -> ReqId {
        let id = self.id();
        let found = self
            .replies
            .iter()
            .find(|(m, u, _)| *u == request.url && m.is_none_or(|m| m == request.method));
        match found.map(|(_, _, r)| r) {
            Some(Reply::Hang) => {
                self.hung.insert(id);
            }
            Some(Reply::Fail(e)) => self.done.push_back((id, Err(e.clone()))),
            Some(Reply::Respond(r)) => {
                let mut r = r.clone();
                // A HEAD answer carries no body.
                if request.method == Method::Head {
                    r.body.clear();
                }
                // As an adapter does: stop at the limit, if the request allows it.
                if request.truncate && r.body.len() > request.max_bytes {
                    r.body.truncate(request.max_bytes);
                    r.truncated = true;
                }
                self.done.push_back((id, Ok(r)));
            }
            None => {
                let r = Response::new(request.url.clone(), 404, b"not found".to_vec());
                self.done.push_back((id, Ok(r)));
            }
        }
        self.requests.push(request);
        id
    }

    fn poll(&mut self) -> Option<Completion> {
        self.done.pop_front()
    }

    fn cancel(&mut self, id: ReqId) {
        self.cancelled.push(id);
        self.done.retain(|(i, _)| *i != id);
        self.hung.remove(&id);
    }

    fn open(&mut self, request: Request, kind: StreamKind) -> Option<ReqId> {
        let script = self.scripts.get(&request.url)?;
        let (events, echo) = (script.events.clone(), script.echo);
        let id = self.id();
        for e in events {
            self.events.push_back((id, e));
        }
        self.open.insert(id, Open { kind, echo });
        self.requests.push(request);
        Some(id)
    }

    fn send(&mut self, id: ReqId, message: Message) {
        let echo = self.open.get(&id).is_some_and(|o| o.echo);
        if echo {
            self.events
                .push_back((id, StreamEvent::Message(message.clone())));
        }
        self.sent.push((id, message));
    }

    fn close(&mut self, id: ReqId, code: u16) {
        self.closed.push((id, code));
        let Some(open) = self.open.remove(&id) else {
            return;
        };
        if matches!(open.kind, StreamKind::WebSocket { .. }) {
            // The handshake completes at once and the close event follows.
            let closed = StreamEvent::Closed(Ok(Some((code, String::new()))));
            self.events.push_back((id, closed));
        } else {
            self.events.retain(|(i, _)| *i != id);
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
    fn replays_pages_by_method_and_404s_the_rest() {
        let mut net = FixtureNet::new();
        net.page("http://a/x", 200, &[("Content-Type", "text/plain")], b"hi")
            .on(Method::Put, "http://a/y", 204, &[], b"");
        let get = net.fetch(Request::get("http://a/x", 100));
        let mut put = Request::get("http://a/y", 100);
        let wrong = net.fetch(put.clone());
        put.method = Method::Put;
        let right = net.fetch(put);
        let (id, r) = net.poll().unwrap();
        let r = r.unwrap();
        assert_eq!((id, r.status, r.body.as_slice()), (get, 200, &b"hi"[..]));
        assert_eq!(r.content_type.as_deref(), Some("text/plain"));
        assert_eq!(net.poll().unwrap().0, wrong);
        let (id, r) = net.poll().unwrap();
        assert_eq!((id, r.unwrap().status), (right, 204));
        assert_eq!(net.requests.len(), 3);
    }

    #[test]
    fn hang_fail_and_cancel() {
        let mut net = FixtureNet::new();
        net.hang("http://a/slow")
            .fail("http://a/down", NetError::Failed("refused".into()));
        net.fetch(Request::get("http://a/slow", 1));
        let down = net.fetch(Request::get("http://a/down", 1));
        let (id, r) = net.poll().unwrap();
        assert_eq!(
            (id, r.unwrap_err()),
            (down, NetError::Failed("refused".into()))
        );
        assert!(net.poll().is_none());
    }

    #[test]
    fn streams_replay_echo_and_close() {
        let mut net = FixtureNet::new();
        let open = StreamEvent::Open {
            status: 200,
            headers: vec![],
            protocol: None,
        };
        net.stream(
            "http://a/events",
            vec![open.clone(), StreamEvent::Data(b"x".to_vec())],
        )
        .echo("ws://a/ws");
        // Unscripted: unsupported.
        assert!(
            net.open(Request::get("http://a/nope", 0), StreamKind::EventSource)
                .is_none()
        );

        let sse = net
            .open(Request::get("http://a/events", 0), StreamKind::EventSource)
            .unwrap();
        let ws = net
            .open(
                Request::get("ws://a/ws", 0),
                StreamKind::WebSocket { protocols: vec![] },
            )
            .unwrap();
        assert_eq!(net.poll_stream(), Some((sse, open)));
        net.send(ws, Message::Text("ping".into()));
        net.close(sse, 1000);
        // The closed EventSource is silent; the WebSocket echoes, then closes.
        let mut got = Vec::new();
        while let Some((id, e)) = net.poll_stream() {
            got.push((id == ws, e));
        }
        assert_eq!(got.len(), 2);
        assert!(got.iter().all(|(is_ws, _)| *is_ws));
        assert_eq!(got[1].1, StreamEvent::Message(Message::Text("ping".into())));
        net.close(ws, 1001);
        assert_eq!(
            net.poll_stream(),
            Some((ws, StreamEvent::Closed(Ok(Some((1001, String::new()))))))
        );
        assert_eq!(net.open_streams(), 0);
        assert_eq!(net.closed, vec![(sse, 1000), (ws, 1001)]);
    }
}
