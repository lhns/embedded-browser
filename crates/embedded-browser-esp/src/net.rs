//! [`Net`] over `esp_http_client` (through esp-idf-sys), HTTPS verified against the mbedTLS
//! certificate bundle. `fetch` only queues: worker threads do the blocking I/O and
//! [`Net::poll`] drains their completions on the engine thread (ADR 0003).
//!
//! Streams (`Net::open`) each run on a thread of their own, so a long-lived connection never
//! holds a fetch worker: an EventSource is a GET read in chunks, a WebSocket is tungstenite
//! over `esp_transport` (the TCP/TLS layer `esp_http_client` already links). Their logic is in
//! `session.rs` and `streams.rs`, which test on the host.
//!
//! The build is `panic = abort`: a panic resets the device, so nothing reachable here panics
//! (no indexing past a checked length, no `unwrap` on I/O) and lengths from the server only
//! reach `try_reserve`.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use embedded_browser::{
    FileNet, Message, Method, Net, NetError, ReqId, Request, Response, StreamEvent, StreamKind,
};
use esp_idf_svc::sys;

use crate::headers;
use crate::jobs::Jobs;
use crate::limits::{self, Budget, Stop};
use crate::session::{self, Body, Chunk, Cmd, Msg, Out, Port, Rejected, Target, Timed};
use crate::streams::{Kind, Push, Streams};

type Completion = (ReqId, Result<Response, NetError>);

/// Worker and connection settings.
#[derive(Clone, Debug)]
pub struct EspNetConfig {
    /// Requests that run at once. Each worker is a thread with its own stack and, while it
    /// runs a request, one connection (about 22 KB of TLS buffers with dynamic buffers).
    pub workers: usize,
    /// Stack per worker, allocated in PSRAM. mbedTLS's handshake needs about 8-12 KB.
    pub stack_size: usize,
    /// Longest wait for one read, write or connect.
    pub timeout: Duration,
    /// Longest a fetch may take in all. A server that trickles bytes would hold a worker
    /// (and with two of them, all networking) for as long as it liked otherwise.
    pub deadline: Duration,
    /// Streams (EventSource, WebSocket) open at once, each on its own thread; `Net::open`
    /// answers `None` past this. A WebSocket over TLS costs about 22 KB of buffers.
    pub max_streams: usize,
    /// Stack per stream thread, allocated in PSRAM.
    pub stream_stack_size: usize,
}

impl Default for EspNetConfig {
    fn default() -> Self {
        Self {
            workers: 2,
            stack_size: 24 * 1024,
            timeout: Duration::from_secs(20),
            deadline: Duration::from_secs(120),
            max_streams: 2,
            stream_stack_size: 32 * 1024,
        }
    }
}

/// `http:` and `https:` through worker threads; `file:` is read synchronously like
/// [`FileNet`] (an SD card mounted in the VFS).
pub struct EspNet {
    /// Ids of fetches and streams come from one counter: unique among all requests.
    next: u64,
    shared: Arc<Shared>,
    config: EspNetConfig,
}

type State = Jobs<ReqId, Request, Result<Response, NetError>>;
type StreamState = Streams<ReqId, Out, Cmd>;

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    streams: Mutex<StreamState>,
    /// Signalled when a stream queue has room or a command arrives.
    room: Condvar,
    /// The `EspNet` is gone: stream threads stop.
    closed: AtomicBool,
    /// Bytes the workers hold for responses they are still reading (`Net::held_bytes`).
    inflight: AtomicUsize,
}

/// A worker's response buffer as `Shared::inflight` counts it: the capacity it holds now, until
/// the result is queued (the worker drops this under the state lock that `finish` takes, and
/// `held_bytes` reads under it, so no byte is in both places or in neither).
struct Tally<'a> {
    total: &'a AtomicUsize,
    held: usize,
}

impl<'a> Tally<'a> {
    fn new(total: &'a AtomicUsize) -> Self {
        Self { total, held: 0 }
    }

    /// The buffer now has room for `capacity` bytes.
    fn set(&mut self, capacity: usize) {
        if capacity >= self.held {
            self.total.fetch_add(capacity - self.held, Ordering::Relaxed);
        } else {
            self.total.fetch_sub(self.held - capacity, Ordering::Relaxed);
        }
        self.held = capacity;
    }
}

/// Make room for `extra` more bytes of a body, counted before the allocation: while the
/// buffer grows, the old block and the new one are both live, so the tally holds both until
/// the move is done. A reading taken meanwhile never sees the larger capacity uncounted (it
/// would look like the page's bytes).
fn grow(
    data: &mut Vec<u8>,
    extra: usize,
    tally: &mut Tally,
) -> Result<(), std::collections::TryReserveError> {
    let need = data.len() + extra;
    if need <= data.capacity() {
        return Ok(());
    }
    // Amortized doubling, as `Vec::reserve` would, but with the target known in advance.
    let target = need.max(data.capacity() * 2);
    tally.set(data.capacity() + target);
    let grown = limits::reserve_exact(data, target - data.len());
    tally.set(data.capacity());
    grown
}

impl Drop for Tally<'_> {
    fn drop(&mut self) {
        self.total.fetch_sub(self.held, Ordering::Relaxed);
    }
}

impl EspNet {
    pub fn new(config: EspNetConfig) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            wake: Condvar::new(),
            streams: Mutex::new(Streams::new(config.max_streams)),
            room: Condvar::new(),
            closed: AtomicBool::new(false),
            inflight: AtomicUsize::new(0),
        });
        let config_copy = config.clone();
        for i in 0..config.workers.max(1) {
            let (shared, config) = (shared.clone(), config.clone());
            crate::spawn_psram(&format!("eb-net{i}"), config.stack_size, move || {
                worker(&shared, &config)
            })?;
        }
        Ok(Self {
            next: 0,
            shared,
            config: config_copy,
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.shared.state()
    }
}

impl Shared {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn streams(&self) -> std::sync::MutexGuard<'_, StreamState> {
        self.streams.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Drop for EspNet {
    /// Workers finish the request they are in and exit; they are not joined.
    fn drop(&mut self) {
        self.state().closed = true;
        self.shared.closed.store(true, Ordering::Relaxed);
        self.shared.wake.notify_all();
        self.shared.room.notify_all();
    }
}

impl Net for EspNet {
    fn fetch(&mut self, request: Request) -> ReqId {
        self.next += 1;
        assert!(self.next < ReqId::CORE, "ids from ReqId::CORE up are the core's");
        let id = ReqId(self.next);
        if request.url.starts_with("http://") || request.url.starts_with("https://") {
            self.state().push(id, request);
            self.shared.wake.notify_one();
        } else {
            let result = FileNet::serve(&request);
            self.state().finish(id, result);
        }
        id
    }

    fn poll(&mut self) -> Option<Completion> {
        self.state().poll()
    }

    /// A request in flight runs to its end; its completion is dropped.
    fn cancel(&mut self, id: ReqId) {
        self.state().cancel(id);
    }

    /// What the engine's reading leaves out: bodies read so far by the workers, results waiting
    /// to be polled and the streams' queues.
    fn held_bytes(&self) -> usize {
        let state = self.state();
        self.shared.inflight.load(Ordering::Relaxed)
            + state.done_bytes(|r| r.as_ref().map_or(0, |r| r.body.len()))
            + self.shared.streams().queued_bytes()
    }

    fn open(&mut self, request: Request, kind: StreamKind) -> Option<ReqId> {
        let http = request.url.starts_with("http://") || request.url.starts_with("https://");
        let ws = request.url.starts_with("ws://") || request.url.starts_with("wss://");
        let (kind, protocols) = match kind {
            StreamKind::EventSource if http => (Kind::EventSource, Vec::new()),
            StreamKind::WebSocket { protocols } if http || ws => (Kind::WebSocket, protocols),
            _ => return None,
        };
        let id = ReqId(self.next + 1);
        assert!(id.0 < ReqId::CORE, "ids from ReqId::CORE up are the core's");
        if !self.shared.streams().open(id, kind) {
            return None;
        }
        let (shared, config) = (self.shared.clone(), self.config.clone());
        let spawned = crate::spawn_psram(
            &format!("eb-stream{}", id.0),
            self.config.stream_stack_size,
            move || {
                let mut port = StreamPort {
                    shared: shared.clone(),
                    id,
                };
                match kind {
                    Kind::EventSource => event_source(&request, &config, &mut port),
                    Kind::WebSocket => web_socket(&request, &protocols, &config, &mut port),
                }
                shared.streams().finish(id);
            },
        );
        if spawned.is_err() {
            self.shared.streams().finish(id);
            return None;
        }
        self.next += 1;
        Some(id)
    }

    fn send(&mut self, id: ReqId, message: Message) {
        let (msg, size) = match message {
            Message::Text(t) => {
                let n = t.len();
                (Msg::Text(t), n)
            }
            Message::Binary(b) => {
                let n = b.len();
                (Msg::Binary(b), n)
            }
        };
        self.shared.streams().send(id, Cmd::Send(msg), size);
        self.shared.room.notify_all();
    }

    fn close(&mut self, id: ReqId, code: u16) {
        self.shared.streams().close(id, Cmd::Close(code));
        self.shared.room.notify_all();
    }

    fn poll_stream(&mut self) -> Option<(ReqId, StreamEvent)> {
        let (id, out) = self.shared.streams().poll()?;
        // The queue has room again.
        self.shared.room.notify_all();
        let event = match out {
            Out::Open {
                status,
                headers,
                protocol,
            } => StreamEvent::Open {
                status,
                headers,
                protocol,
            },
            Out::Data(d) => StreamEvent::Data(d),
            Out::Message(Msg::Text(t)) => StreamEvent::Message(Message::Text(t)),
            Out::Message(Msg::Binary(b)) => StreamEvent::Message(Message::Binary(b)),
            Out::Closed(r) => StreamEvent::Closed(r.map_err(NetError::Failed)),
        };
        Some((id, event))
    }
}

/// A stream thread's link to the queues in [`Shared`].
struct StreamPort {
    shared: Arc<Shared>,
    id: ReqId,
}

impl Port for StreamPort {
    fn emit(&mut self, out: Out) -> Result<(), Rejected> {
        let size = out.size();
        match self.shared.streams().push(self.id, out, size) {
            Push::Queued => Ok(()),
            Push::Full(out) => Err(Rejected::Full(out)),
            Push::Gone => Err(Rejected::Gone),
        }
    }

    fn commands(&mut self) -> Option<(Vec<Cmd>, bool)> {
        if self.shared.closed.load(Ordering::Relaxed) {
            return None;
        }
        let c = self.shared.streams().take_commands(self.id)?;
        Some((c.list, c.overflowed))
    }

    fn alive(&mut self) -> bool {
        !self.shared.closed.load(Ordering::Relaxed) && self.shared.streams().alive(self.id)
    }

    fn wait(&mut self, d: Duration) {
        let guard = self.shared.streams();
        let _ = self.shared.room.wait_timeout(guard, d);
    }
}

/// Read timeout of a stream once open, which bounds how soon a host close is noticed.
const STREAM_TICK_MS: c_int = 500;

fn fail(port: &mut StreamPort, why: impl std::fmt::Display) {
    let _ = port.emit(Out::Closed(Err(why.to_string())));
}

/// A GET whose body is delivered as it arrives. The headers are the core's (`Cookie`, no
/// `Accept-Encoding`); every response header goes to the host in `Open` (names in lower case,
/// like the simulator's), 3xx included, since the core follows redirects.
fn event_source(request: &Request, config: &EspNetConfig, port: &mut StreamPort) {
    let result = (|| {
        refuse_private(request)?;
        let mut client = Client::new(config.timeout)?;
        let mut sent: Vec<(&str, &str)> = Vec::new();
        sent.extend(
            request
                .headers
                .iter()
                .filter(|(k, _)| !k.eq_ignore_ascii_case("content-length"))
                .map(|(k, v)| (k.as_str(), v.as_str())),
        );
        client.send(Method::Get, &request.url, &sent, &[])?;
        let open = Out::Open {
            status: client.status(),
            headers: client
                .take_headers()
                .into_iter()
                .map(|(k, v)| (k.to_ascii_lowercase(), v))
                .collect(),
            protocol: None,
        };
        if port.emit(open).is_err() {
            return Ok(());
        }
        // From here a silent server is normal: read in short turns and look at the stop
        // signal between them.
        check("timeout", unsafe {
            sys::esp_http_client_set_timeout_ms(client.raw, STREAM_TICK_MS)
        })?;
        session::pump_body(&mut ClientBody(&mut client), port);
        Ok::<(), NetError>(())
    })();
    if let Err(e) = result {
        fail(port, e);
    }
}

struct ClientBody<'a>(&'a mut Client);

impl Body for ClientBody<'_> {
    fn read(&mut self, buf: &mut [u8]) -> Result<Chunk, String> {
        let n = unsafe {
            sys::esp_http_client_read(
                self.0.raw,
                buf.as_mut_ptr().cast::<c_char>(),
                buf.len() as c_int,
            )
        };
        match n {
            0 => Ok(Chunk::End),
            n if n > 0 => Ok(Chunk::Data(n as usize)),
            n if n == -(sys::ESP_ERR_HTTP_EAGAIN as c_int) => Ok(Chunk::Idle),
            n => Err(format!("read: error {n}")),
        }
    }
}

fn web_socket(
    request: &Request,
    protocols: &[String],
    config: &EspNetConfig,
    port: &mut StreamPort,
) {
    let (req, target) = match session::ws_request(&request.url, &request.headers, protocols) {
        Ok(r) => r,
        Err(e) => return fail(port, e),
    };
    if request.block_private
        && let Err(e) = embedded_browser::resolve_public(&target.host, target.port)
    {
        return fail(port, e);
    }
    let transport = match Transport::connect(&target, config.timeout) {
        Ok(t) => t,
        Err(e) => return fail(port, e),
    };
    if !port.alive() {
        return;
    }
    session::ws_run(transport, req, config.timeout, port);
}

/// `esp_transport` (TCP, or TLS against the certificate bundle) as a `Read + Write` stream.
struct Transport {
    handle: sys::esp_transport_handle_t,
    /// Read timeout; a timeout is `WouldBlock`, which tungstenite resumes from.
    read_ms: c_int,
    write_ms: c_int,
}

impl Transport {
    fn connect(target: &Target, timeout: Duration) -> Result<Self, String> {
        let ms = timeout.as_millis().min(i32::MAX as u128) as c_int;
        let host = CString::new(target.host.as_str()).map_err(|_| "NUL in host".to_owned())?;
        // SAFETY: plain constructors; the handle is destroyed in `Drop`.
        let handle = unsafe {
            if target.secure {
                let t = sys::esp_transport_ssl_init();
                if !t.is_null() {
                    sys::esp_transport_ssl_crt_bundle_attach(t, Some(sys::esp_crt_bundle_attach));
                }
                t
            } else {
                sys::esp_transport_tcp_init()
            }
        };
        if handle.is_null() {
            return Err("transport: out of memory".into());
        }
        let this = Self {
            handle,
            read_ms: ms,
            write_ms: ms,
        };
        // SAFETY: `handle` is live, `host` outlives the call.
        let r =
            unsafe { sys::esp_transport_connect(handle, host.as_ptr(), target.port.into(), ms) };
        if r < 0 {
            return Err(format!("connect to {}:{} failed", target.host, target.port));
        }
        Ok(this)
    }
}

impl Timed for Transport {
    fn set_read_timeout(&mut self, timeout: Duration) {
        self.read_ms = timeout.as_millis().min(i32::MAX as u128) as c_int;
    }
}

impl Read for Transport {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let len = buf.len().min(c_int::MAX as usize) as c_int;
        // SAFETY: `buf` is valid for `len` bytes.
        let n = unsafe {
            sys::esp_transport_read(
                self.handle,
                buf.as_mut_ptr().cast::<c_char>(),
                len,
                self.read_ms,
            )
        };
        match n {
            0 => Err(io::ErrorKind::WouldBlock.into()),
            n if n > 0 => Ok(n as usize),
            // The peer closed or the socket failed: end of stream, as a TCP read gives, so
            // tungstenite finishes a close handshake the peer ended with a FIN. A cut without
            // a close handshake is still reported by tungstenite.
            _ => Ok(0),
        }
    }
}

impl Write for Transport {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let len = buf.len().min(c_int::MAX as usize) as c_int;
        // SAFETY: `buf` is valid for `len` bytes.
        let n = unsafe {
            sys::esp_transport_write(
                self.handle,
                buf.as_ptr().cast::<c_char>(),
                len,
                self.write_ms,
            )
        };
        match n {
            0 => Err(io::ErrorKind::WouldBlock.into()),
            n if n > 0 => Ok(n as usize),
            n => Err(io::Error::other(format!("transport write: error {n}"))),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        // SAFETY: `handle` came from an `esp_transport_*_init` and is destroyed once.
        unsafe {
            sys::esp_transport_close(self.handle);
            sys::esp_transport_destroy(self.handle);
        }
    }
}

fn worker(shared: &Shared, config: &EspNetConfig) {
    loop {
        let (id, request, cancel) = {
            let mut state = shared.state();
            loop {
                if state.closed {
                    return;
                }
                if let Some(job) = state.start() {
                    break job;
                }
                state = shared.wake.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };
        let mut tally = Tally::new(&shared.inflight);
        let result = http(
            &request,
            config,
            &Budget::new(config.deadline, cancel),
            &mut tally,
        );
        // The tally stops counting the body under the lock that queues it, and `held_bytes`
        // reads both under that lock: the body is counted once, never twice or not at all.
        let mut state = shared.state();
        state.finish(id, result);
        drop(tally);
        drop(state);
    }
}

/// Network safety (docs/api.md): for a request with `block_private`, resolve the host and
/// refuse a private address, with the core's `Unsupported`.
///
/// Known window: `esp_http_client` and `esp_transport` resolve the name again when they
/// connect, so a name that answers public here and private there (DNS rebinding) gets
/// through. Connecting to the checked address would need the IP as the URL host, which also
/// makes it the TLS SNI name (`common_name` only steers certificate verification), and
/// servers behind shared addresses answer SNI-less handshakes wrongly or not at all.
fn refuse_private(request: &Request) -> Result<(), NetError> {
    if !request.block_private {
        return Ok(());
    }
    let url = url::Url::parse(&request.url).map_err(|e| NetError::Failed(format!("url: {e}")))?;
    let host = url
        .host_str()
        .ok_or_else(|| NetError::Failed("url without a host".into()))?;
    let port = url.port_or_known_default().unwrap_or(80);
    embedded_browser::resolve_public(host, port).map(drop)
}

/// One request. Redirects are the core's to follow (it owns the cookie jar), so a `3xx` with
/// a `Location` comes back as it is, without its body.
fn http(
    request: &Request,
    config: &EspNetConfig,
    budget: &Budget,
    tally: &mut Tally,
) -> Result<Response, NetError> {
    refuse_private(request)?;
    let mut client = Client::new(config.timeout)?;
    // Accept-Encoding and Cookie come from the core in `request.headers`; it decodes the body.
    let mut sent: Vec<(&str, &str)> = Vec::new();
    sent.extend(
        request
            .headers
            .iter()
            .filter(|(k, _)| !k.eq_ignore_ascii_case("content-length"))
            .map(|(k, v)| (k.as_str(), v.as_str())),
    );
    client.send(request.method, &request.url, &sent, &request.body)?;

    let status = client.status();
    let all = client.take_headers();
    let mut response = Response::new(request.url.clone(), status, Vec::new());
    response.content_type = headers::first(&all, "content-type").map(str::to_owned);
    response.headers = headers::kept(&all);
    if matches!(status, 301 | 302 | 303 | 307 | 308) && headers::first(&all, "location").is_some() {
        return Ok(response);
    }

    // A HEAD answer, a 204 and a 304 have no body; a HEAD or a 304 may still declare the
    // length of the body they do not send, so it is neither checked nor waited for.
    if request.method == Method::Head || matches!(status, 204 | 304) {
        return Ok(response);
    }
    let declared =
        headers::first(&all, "content-length").and_then(|l| l.trim().parse::<usize>().ok());
    if !request.truncate && declared.is_some_and(|l| l > request.max_bytes) {
        return Err(NetError::TooLarge);
    }
    let mut data =
        limits::with_capacity(declared.unwrap_or(0).min(request.max_bytes)).map_err(oom)?;
    tally.set(data.capacity());
    let mut buf = [0u8; 1024];
    loop {
        budget.check().map_err(stopped)?;
        let n = client.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if data.len() + n > request.max_bytes {
            if !request.truncate {
                return Err(NetError::TooLarge);
            }
            // Keep what fits and drop the connection (`Client`'s `Drop`) with the rest unread.
            let room = request.max_bytes - data.len();
            grow(&mut data, room, tally).map_err(oom)?;
            data.extend_from_slice(&buf[..room]);
            response.body = data;
            response.truncated = true;
            return Ok(response);
        }
        grow(&mut data, n, tally).map_err(oom)?;
        data.extend_from_slice(&buf[..n]);
    }
    // The connection closed before the declared length: an error, not a short page (the
    // cache would keep it).
    if declared.is_some_and(|l| data.len() < l) {
        return Err(NetError::Failed(format!(
            "body cut short: {} of {} bytes",
            data.len(),
            declared.unwrap_or(0)
        )));
    }
    response.body = data;
    Ok(response)
}

fn oom(_: std::collections::TryReserveError) -> NetError {
    NetError::Failed("out of memory".into())
}

fn stopped(s: Stop) -> NetError {
    match s {
        Stop::Cancelled => NetError::Failed("cancelled".into()),
        Stop::TimedOut => NetError::Failed("timed out".into()),
    }
}

/// `esp_http_client` driven directly: esp-idf-svc's connection keeps one value per header
/// name, so a second `Set-Cookie` would replace the first. Here the event handler collects
/// every response header.
struct Client {
    raw: sys::esp_http_client_handle_t,
    /// The client's `user_data`, filled by [`on_event`] while the response headers are read.
    /// A raw pointer from `Box::into_raw`, not a `Box`: the C side holds it, so no unique
    /// Rust reference may exist while a client call runs. Freed in `Drop` after the cleanup,
    /// which can still raise events.
    headers: *mut Headers,
}

/// The response headers as they arrive.
#[derive(Default)]
struct Headers {
    list: Vec<(String, String)>,
    /// Bytes of names and values so far.
    bytes: usize,
    /// More than [`MAX_HEADER_BYTES`] arrived; the rest was dropped.
    overflow: bool,
}

/// Most response header bytes kept. A handler's error does not stop `esp_http_client`, so
/// the request fails after the headers instead.
const MAX_HEADER_BYTES: usize = 64 * 1024;

fn check(what: &str, code: sys::esp_err_t) -> Result<(), NetError> {
    match sys::EspError::from(code) {
        None => Ok(()),
        Some(e) => Err(NetError::Failed(format!("{what}: {e}"))),
    }
}

fn c_string(s: &str) -> Result<CString, NetError> {
    CString::new(s).map_err(|_| NetError::Failed(format!("NUL in {s:?}")))
}

extern "C" fn on_event(event: *mut sys::esp_http_client_event_t) -> sys::esp_err_t {
    // SAFETY: ESP-IDF passes a valid event, or null.
    let Some(event) = (unsafe { event.as_ref() }) else {
        return sys::ESP_FAIL as sys::esp_err_t;
    };
    if event.event_id == sys::esp_http_client_event_id_t_HTTP_EVENT_ON_HEADER
        && !event.header_key.is_null()
        && !event.header_value.is_null()
        && !event.user_data.is_null()
    {
        // SAFETY: key and value are NUL-terminated strings the client owns for the duration
        // of the event; `user_data` is the `Headers` of the `Client` driving this
        // connection, live until after its cleanup, and events come synchronously on the
        // thread inside that client's call, while `Client` holds no reference to it.
        let (key, value, headers) = unsafe {
            (
                CStr::from_ptr(event.header_key).to_string_lossy(),
                CStr::from_ptr(event.header_value).to_string_lossy(),
                &mut *event.user_data.cast::<Headers>(),
            )
        };
        headers.bytes += key.len() + value.len();
        if headers.bytes > MAX_HEADER_BYTES {
            headers.overflow = true;
        } else {
            headers.list.push((key.into_owned(), value.into_owned()));
        }
    }
    sys::ESP_OK as sys::esp_err_t
}

impl Client {
    fn new(timeout: Duration) -> Result<Self, NetError> {
        let headers = Box::into_raw(Box::<Headers>::default());
        let config = sys::esp_http_client_config_t {
            // The client insists on a valid URL here; `send` sets the real one.
            url: c"http://127.0.0.1".as_ptr(),
            event_handler: Some(on_event),
            user_data: headers.cast::<c_void>(),
            // HTTPS: verify against the certificate bundle built into the image.
            crt_bundle_attach: Some(sys::esp_crt_bundle_attach),
            timeout_ms: timeout.as_millis().min(i32::MAX as u128) as _,
            disable_auto_redirect: true,
            ..Default::default()
        };
        // SAFETY: `config` and the strings it points to outlive the call, which copies them.
        let raw = unsafe { sys::esp_http_client_init(&config) };
        if raw.is_null() {
            // SAFETY: from `Box::into_raw` above; no client holds it.
            drop(unsafe { Box::from_raw(headers) });
            return Err(NetError::Failed("client: out of memory".into()));
        }
        Ok(Self { raw, headers })
    }

    /// Connect, send the request and read the response headers (see [`Client::take_headers`]).
    fn send(
        &mut self,
        method: Method,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<(), NetError> {
        let url = c_string(url)?;
        check("connect", unsafe {
            sys::esp_http_client_set_url(self.raw, url.as_ptr())
        })?;
        let m = match method {
            Method::Get => sys::esp_http_client_method_t_HTTP_METHOD_GET,
            Method::Post => sys::esp_http_client_method_t_HTTP_METHOD_POST,
            Method::Put => sys::esp_http_client_method_t_HTTP_METHOD_PUT,
            Method::Delete => sys::esp_http_client_method_t_HTTP_METHOD_DELETE,
            Method::Patch => sys::esp_http_client_method_t_HTTP_METHOD_PATCH,
            Method::Head => sys::esp_http_client_method_t_HTTP_METHOD_HEAD,
            Method::Options => sys::esp_http_client_method_t_HTTP_METHOD_OPTIONS,
            // `Method` is non-exhaustive: a method added later needs handling here.
            m => return Err(NetError::Unsupported(m.as_str().into())),
        };
        check("connect", unsafe {
            sys::esp_http_client_set_method(self.raw, m)
        })?;
        for (name, value) in headers {
            if !headers::sendable(name, value) {
                return Err(NetError::Failed(format!("header {name:?} is not sendable")));
            }
            let (name, value) = (c_string(name)?, c_string(value)?);
            check("connect", unsafe {
                sys::esp_http_client_set_header(self.raw, name.as_ptr(), value.as_ptr())
            })?;
        }
        // The declared length and the bytes written must agree.
        let body = if method.has_body() { body } else { &[] };
        let len = c_int::try_from(body.len())
            .map_err(|_| NetError::Unsupported("request body over 2 GB".into()))?;
        check("connect", unsafe {
            sys::esp_http_client_open(self.raw, len)
        })?;
        let mut sent = 0;
        while sent < body.len() {
            let n = unsafe {
                sys::esp_http_client_write(
                    self.raw,
                    body[sent..].as_ptr().cast::<c_char>(),
                    (body.len() - sent) as c_int,
                )
            };
            if n <= 0 {
                return Err(NetError::Failed(format!("send: error {n}")));
            }
            sent += n as usize;
        }
        let n = unsafe { sys::esp_http_client_fetch_headers(self.raw) };
        if n < 0 {
            return Err(NetError::Failed(format!("response: error {n}")));
        }
        // SAFETY: no client call runs, so the event handler does not hold it.
        if unsafe { (*self.headers).overflow } {
            return Err(NetError::Failed(format!(
                "response headers over {MAX_HEADER_BYTES} bytes"
            )));
        }
        Ok(())
    }

    /// The response headers read by [`Client::send`].
    fn take_headers(&mut self) -> Vec<(String, String)> {
        // SAFETY: no client call runs, so the event handler does not hold it.
        std::mem::take(unsafe { &mut (*self.headers).list })
    }

    fn status(&self) -> u16 {
        unsafe { sys::esp_http_client_get_status_code(self.raw) as u16 }
    }

    fn read(&mut self, buf: &mut [u8]) -> Result<usize, NetError> {
        let n = unsafe {
            sys::esp_http_client_read(
                self.raw,
                buf.as_mut_ptr().cast::<c_char>(),
                buf.len() as c_int,
            )
        };
        usize::try_from(n).map_err(|_| NetError::Failed(format!("read: error {n}")))
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // SAFETY: `raw` came from `esp_http_client_init` and is cleaned up once (cleanup
        // also closes the connection, on every error path); `headers` is freed after it,
        // since cleanup can still dispatch events.
        unsafe {
            sys::esp_http_client_cleanup(self.raw);
            drop(Box::from_raw(self.headers));
        }
    }
}
