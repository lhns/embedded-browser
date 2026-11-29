//! [`Net`] over `esp_http_client` (through esp-idf-svc), HTTPS verified against the mbedTLS
//! certificate bundle. `fetch` only queues: worker threads do the blocking I/O and
//! [`Net::poll`] drains their completions on the engine thread (ADR 0003).

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use embedded_browser::{FileNet, Method, Net, NetError, ReqId, Request, Response};
use esp_idf_svc::http::client::{Configuration, EspHttpConnection, FollowRedirectsPolicy};
use esp_idf_svc::sys;

type Completion = (ReqId, Result<Response, NetError>);

/// Response headers passed on to the engine (its HTTP cache reads these).
const KEPT_HEADERS: [&str; 5] = ["etag", "last-modified", "cache-control", "expires", "date"];

/// Worker and connection settings.
#[derive(Clone, Debug)]
pub struct EspNetConfig {
    /// Requests that run at once. Each worker is a thread with its own stack and, while it
    /// runs a request, one connection (about 22 KB of TLS buffers with dynamic buffers).
    pub workers: usize,
    /// Stack per worker, allocated in PSRAM. mbedTLS's handshake needs about 8-12 KB.
    pub stack_size: usize,
    pub timeout: Duration,
    pub user_agent: String,
    pub max_redirects: usize,
}

impl Default for EspNetConfig {
    fn default() -> Self {
        Self {
            workers: 2,
            stack_size: 24 * 1024,
            timeout: Duration::from_secs(20),
            user_agent: "embedded-browser/0.0 (ESP-IDF)".into(),
            max_redirects: 5,
        }
    }
}

/// `http:` and `https:` through worker threads; `file:` is read synchronously like
/// [`FileNet`] (an SD card mounted in the VFS).
pub struct EspNet {
    next: u64,
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

// Plain Mutex + Condvar queues, not std::sync::mpsc: std's channels use 64-byte aligned
// `CachePadded` values, which hit the Xtensa stack-realignment bug (ADR 0007).
#[derive(Default)]
struct State {
    queue: VecDeque<(ReqId, Request)>,
    done: VecDeque<Completion>,
    cancelled: HashSet<ReqId>,
    closed: bool,
}

impl EspNet {
    pub fn new(config: EspNetConfig) -> std::io::Result<Self> {
        let shared = Arc::new(Shared::default());
        for i in 0..config.workers.max(1) {
            let (shared, config) = (shared.clone(), config.clone());
            crate::spawn_psram(&format!("eb-net{i}"), config.stack_size, move || {
                worker(&shared, &config)
            })?;
        }
        Ok(Self { next: 0, shared })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.shared.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Drop for EspNet {
    /// Workers finish the request they are in and exit; they are not joined.
    fn drop(&mut self) {
        self.state().closed = true;
        self.shared.wake.notify_all();
    }
}

impl Net for EspNet {
    fn fetch(&mut self, request: Request) -> ReqId {
        self.next += 1;
        let id = ReqId(self.next);
        let mut state = self.state();
        if request.url.starts_with("http://") || request.url.starts_with("https://") {
            state.queue.push_back((id, request));
            drop(state);
            self.shared.wake.notify_one();
        } else {
            let result = match request.method {
                Method::Get => FileNet::read(&request.url, request.max_bytes),
                Method::Post => Err(NetError::Unsupported("POST to file:".into())),
            };
            state.done.push_back((id, result));
        }
        id
    }

    fn poll(&mut self) -> Option<Completion> {
        self.state().done.pop_front()
    }

    fn cancel(&mut self, id: ReqId) {
        let mut state = self.state();
        let (queued, done) = (state.queue.len(), state.done.len());
        state.queue.retain(|(i, _)| *i != id);
        state.done.retain(|(i, _)| *i != id);
        if state.queue.len() == queued && state.done.len() == done {
            // In flight: the worker drops the completion.
            state.cancelled.insert(id);
        }
    }
}

fn worker(shared: &Shared, config: &EspNetConfig) {
    loop {
        let (id, request) = {
            let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if state.closed {
                    return;
                }
                if let Some(job) = state.queue.pop_front() {
                    break job;
                }
                state = shared.wake.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };
        let result = http(&request, config);
        let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.cancelled.remove(&id) {
            state.done.push_back((id, result));
        }
    }
}

/// One request, following redirects ourselves so the response carries the final URL.
fn http(request: &Request, config: &EspNetConfig) -> Result<Response, NetError> {
    let failed = |what: &str, e: sys::EspError| NetError::Failed(format!("{what}: {e}"));
    let mut url = request.url.clone();
    let mut method = request.method;
    let mut body = request.body.as_slice();
    for _ in 0..=config.max_redirects {
        let mut conn = EspHttpConnection::new(&Configuration {
            timeout: Some(config.timeout),
            // HTTPS: verify against the certificate bundle built into the image.
            crt_bundle_attach: Some(sys::esp_crt_bundle_attach),
            follow_redirects_policy: FollowRedirectsPolicy::FollowNone,
            ..Default::default()
        })
        .map_err(|e| failed("client", e))?;

        let length = body.len().to_string();
        // No Accept-Encoding: esp_http_client does not decode gzip, and Response::body
        // must be decoded.
        let mut headers: Vec<(&str, &str)> = vec![("User-Agent", &config.user_agent)];
        headers.extend(
            request
                .headers
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str())),
        );
        let svc_method = match method {
            Method::Get => esp_idf_svc::http::Method::Get,
            Method::Post => {
                headers.push(("Content-Length", &length));
                esp_idf_svc::http::Method::Post
            }
        };
        conn.initiate_request(svc_method, &url, &headers)
            .map_err(|e| failed("connect", e))?;
        if method == Method::Post {
            conn.write_all(body).map_err(|e| failed("send", e))?;
        }
        conn.initiate_response()
            .map_err(|e| failed("response", e))?;

        let status = conn.status();
        if let (301 | 302 | 303 | 307 | 308, Some(location)) = (status, conn.header("Location")) {
            url = url::Url::parse(&url)
                .and_then(|base| base.join(location))
                .map_err(|e| NetError::Failed(format!("redirect to {location}: {e}")))?
                .into();
            if status == 303 || (method == Method::Post && status != 307 && status != 308) {
                method = Method::Get;
                body = &[];
            }
            continue;
        }

        let content_type = conn.header("Content-Type").map(str::to_owned);
        if let Some(encoding) = conn.header("Content-Encoding")
            && !encoding.eq_ignore_ascii_case("identity")
        {
            return Err(NetError::Unsupported(format!(
                "content-encoding {encoding}"
            )));
        }
        let declared = conn
            .header("Content-Length")
            .and_then(|l| l.trim().parse::<usize>().ok());
        if declared.is_some_and(|l| l > request.max_bytes) {
            return Err(NetError::TooLarge);
        }

        let mut data = Vec::with_capacity(declared.unwrap_or(0));
        let mut buf = [0u8; 1024];
        loop {
            let n = conn.read(&mut buf).map_err(|e| failed("read", e))?;
            if n == 0 {
                break;
            }
            if data.len() + n > request.max_bytes {
                return Err(NetError::TooLarge);
            }
            data.extend_from_slice(&buf[..n]);
        }
        let mut response = Response::new(url, status, data);
        response.content_type = content_type;
        // esp-idf-svc looks headers up by name only: keep the ones the core reads.
        response.headers = KEPT_HEADERS
            .iter()
            .filter_map(|&name| Some((name.to_owned(), conn.header(name)?.to_owned())))
            .collect();
        return Ok(response);
    }
    Err(NetError::Failed(format!(
        "more than {} redirects",
        config.max_redirects
    )))
}
