//! A tape of what the browser fetched and what its WebSockets carried (measurement only, feature
//! `js`): with `EB_RECORD=<file>` in the environment, [`SimNet`](crate::net::SimNet) appends
//! every completed `http(s)` response, every stream opened, and every WebSocket message sent and
//! received, so `tools/measure ha-fit` can replay a live site's session without the site.
//!
//! Each record is one header line, then `len` bytes and a newline:
//!
//! ```text
//! http <ms> <req id> <len> <status> <method> <url>    payload: headers ("name: value\n" each), "\n", body
//! open <ms> <stream id> <len> <url>                   payload: empty
//! send <ms> <stream id> <len>                         payload: the text sent
//! recv <ms> <stream id> <len>                         payload: the text received
//! ```
//!
//! `<ms>` is wall time since the tape started. Binary messages and failed requests are not
//! recorded.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::time::Instant;

use embedded_browser::{ReqId, Response};

pub(crate) struct Tape {
    out: BufWriter<File>,
    start: Instant,
    /// The requests in flight: method and URL.
    open: HashMap<ReqId, (String, String)>,
}

impl Tape {
    /// The tape `EB_RECORD` names, if set.
    pub(crate) fn from_env() -> Option<Self> {
        let path = std::env::var_os("EB_RECORD")?;
        let file = File::create(&path).expect("EB_RECORD: create the tape");
        Some(Self {
            out: BufWriter::new(file),
            start: Instant::now(),
            open: HashMap::new(),
        })
    }

    fn record(&mut self, kind: &str, id: u64, meta: &str, payload: &[u8]) {
        let ms = self.start.elapsed().as_millis();
        let len = payload.len();
        let sep = if meta.is_empty() { "" } else { " " };
        let r = writeln!(self.out, "{kind} {ms} {id} {len}{sep}{meta}")
            .and_then(|()| self.out.write_all(payload))
            .and_then(|()| self.out.write_all(b"\n"))
            .and_then(|()| self.out.flush());
        r.expect("EB_RECORD: write the tape");
    }

    pub(crate) fn request(&mut self, id: ReqId, method: &str, url: &str) {
        self.open.insert(id, (method.to_owned(), url.to_owned()));
    }

    pub(crate) fn cancel(&mut self, id: ReqId) {
        self.open.remove(&id);
    }

    /// A request's response; only `http(s)` ones are kept.
    pub(crate) fn response(&mut self, id: ReqId, response: &Response) {
        if let Some((method, url)) = self.open.remove(&id)
            && url.starts_with("http")
        {
            self.http(id.0, &method, &url, response);
        }
    }

    fn http(&mut self, id: u64, method: &str, url: &str, response: &Response) {
        let mut payload = Vec::new();
        for (name, value) in &response.headers {
            payload.extend_from_slice(format!("{name}: {value}\n").as_bytes());
        }
        payload.push(b'\n');
        payload.extend_from_slice(&response.body);
        let meta = format!("{} {method} {url}", response.status);
        self.record("http", id, &meta, &payload);
    }

    pub(crate) fn open(&mut self, id: u64, url: &str) {
        self.record("open", id, url, b"");
    }

    pub(crate) fn send(&mut self, id: u64, text: &str) {
        self.record("send", id, "", text.as_bytes());
    }

    pub(crate) fn recv(&mut self, id: u64, text: &str) {
        self.record("recv", id, "", text.as_bytes());
    }
}
