//! Host requests and streams through the real `Browser` stack (docs/js/j2-design.md section 6):
//! routing by id, the origin rule, delivery, and closing on navigation.

use std::cell::RefCell;
use std::rc::Rc;

use crate::fixture::FixtureNet;
use crate::*;

#[derive(Default)]
struct Seen {
    streams: Vec<(ReqId, StreamEvent)>,
    responses: Vec<(ReqId, u16)>,
    opened: Vec<Result<ReqId, NetError>>,
    fetched: Vec<ReqId>,
    unloads: usize,
}

type StartFn = Box<dyn FnMut(&mut HostCx, &mut Seen)>;

struct Host {
    seen: Rc<RefCell<Seen>>,
    on_start: StartFn,
}

impl ScriptHost for Host {
    fn start(&mut self, cx: &mut HostCx, _scripts: &[PageScript]) {
        (self.on_start)(cx, &mut self.seen.borrow_mut());
    }
    fn dispatch(&mut self, _cx: &mut HostCx, _e: &DomEvent, _p: &[NodeHandle]) -> Outcome {
        Outcome::default()
    }
    fn on_response(&mut self, _cx: &mut HostCx, id: ReqId, r: Result<Response, NetError>) {
        let status = r.map_or(0, |r| r.status);
        self.seen.borrow_mut().responses.push((id, status));
    }
    fn on_stream(&mut self, _cx: &mut HostCx, id: ReqId, event: StreamEvent) {
        self.seen.borrow_mut().streams.push((id, event));
    }
    fn run_tasks(&mut self, _cx: &mut HostCx, _budget_ms: u32) {}
    fn next_wake(&self) -> Option<u64> {
        None
    }
    fn unload(&mut self) {
        self.seen.borrow_mut().unloads += 1;
    }
}

const HTML: &[(&str, &str)] = &[("content-type", "text/html")];

fn open_ev() -> StreamEvent {
    StreamEvent::Open {
        status: 200,
        headers: Vec::new(),
        protocol: None,
    }
}

fn page(on_start: StartFn) -> (Browser<FixtureNet, NoStore, Host>, Rc<RefCell<Seen>>) {
    let mut net = FixtureNet::new();
    net.page("http://t/", 200, HTML, b"<p>one</p><script>1</script>")
        .page("http://t/two", 200, HTML, b"<p>two</p>")
        .page("http://t/api", 200, &[], b"api")
        .stream(
            "http://t/events",
            vec![open_ev(), StreamEvent::Data(b"data: x\n\n".to_vec())],
        )
        .echo("ws://t/ws");
    let seen = Rc::new(RefCell::new(Seen::default()));
    let host = Host {
        seen: seen.clone(),
        on_start,
    };
    let mut b = Browser::new(Config::default(), net).with_scripts(host);
    b.load("http://t/");
    for _ in 0..50 {
        b.tick();
    }
    (b, seen)
}

#[test]
fn host_requests_and_stream_events_reach_the_host_by_id() {
    let (b, seen) = page(Box::new(|cx, seen| {
        seen.fetched
            .push(cx.net.fetch(Request::get("/api", 0)).unwrap());
        seen.opened.push(
            cx.net
                .open(Request::get("/events", 0), StreamKind::EventSource),
        );
        let ws = StreamKind::WebSocket { protocols: vec![] };
        let id = cx.net.open(Request::get("ws://t/ws", 0), ws);
        seen.opened.push(id.clone());
        cx.net.send(id.unwrap(), Message::Text("hi".into()));
    }));
    let seen = seen.borrow();
    // The response is the host's (not dropped as an unknown id) and the page loaded.
    assert_eq!(seen.responses, [(seen.fetched[0], 200)]);
    assert_eq!(b.load_status(), &LoadStatus::Loaded);
    let sse = seen.opened[0].clone().unwrap();
    let ws = seen.opened[1].clone().unwrap();
    let of = |id| -> Vec<&StreamEvent> {
        seen.streams
            .iter()
            .filter(|(i, _)| *i == id)
            .map(|(_, e)| e)
            .collect()
    };
    assert_eq!(
        of(sse),
        [&open_ev(), &StreamEvent::Data(b"data: x\n\n".to_vec())]
    );
    assert_eq!(
        of(ws)[0],
        &StreamEvent::Open {
            status: 101,
            headers: vec![],
            protocol: None
        }
    );
    // `send` went to the net, and the stream request carries the origin rule.
    assert_eq!(b.net().sent, [(ws, Message::Text("hi".into()))]);
    assert!(
        b.net()
            .requests
            .iter()
            .filter(|r| r.url.ends_with("/events") || r.url.starts_with("ws:"))
            .all(|r| r.same_origin)
    );
}

#[test]
fn streams_follow_the_origin_rule_and_the_net_support() {
    let (_b, seen) = page(Box::new(|cx, seen| {
        for (url, kind) in [
            ("http://other/events", StreamKind::EventSource),
            ("ws://other/ws", StreamKind::WebSocket { protocols: vec![] }),
            ("http://t/unscripted", StreamKind::EventSource),
        ] {
            seen.opened.push(cx.net.open(Request::get(url, 0), kind));
        }
    }));
    let seen = seen.borrow();
    assert!(matches!(seen.opened[0], Err(NetError::Failed(_))));
    assert!(matches!(seen.opened[1], Err(NetError::Failed(_))));
    assert!(matches!(seen.opened[2], Err(NetError::Unsupported(_))));
    assert!(seen.streams.is_empty());
}

#[test]
fn navigation_closes_streams_and_drops_their_late_events() {
    let (mut b, seen) = page(Box::new(|cx, seen| {
        seen.opened.push(
            cx.net
                .open(Request::get("/events", 0), StreamKind::EventSource),
        );
        seen.opened.push(cx.net.open(
            Request::get("ws://t/ws", 0),
            StreamKind::WebSocket { protocols: vec![] },
        ));
        seen.fetched
            .push(cx.net.fetch(Request::get("http://t/api", 0)).unwrap());
    }));
    let before = seen.borrow().streams.len();
    let ids: Vec<ReqId> = seen
        .borrow()
        .opened
        .iter()
        .map(|r| r.clone().unwrap())
        .collect();
    b.load("http://t/two");
    for _ in 0..50 {
        b.tick();
    }
    assert_eq!(seen.borrow().unloads, 1);
    assert_eq!(b.net().open_streams(), 0);
    assert_eq!(b.net().closed.len(), 2);
    // The WebSocket's close handshake answers after the navigation: nobody hears it.
    b.net_mut()
        .push(ids[0], StreamEvent::Data(b"data: late\n\n".to_vec()));
    for _ in 0..10 {
        b.tick();
    }
    assert_eq!(seen.borrow().streams.len(), before);
}
