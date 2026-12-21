//! Routing of host requests (docs/js/j2-design.md section 6).
//!
//! A script's `fetch` and XHR go through the same stack as the engine's own requests (HTTP
//! cache, wire, the host `Net`), so their completions come out of the same `poll`, which the
//! engine drains and which would drop an id it does not know. [`RouteNet`] is the outermost
//! layer: it remembers the ids the host asked for ([`RouteNet::fetch_host`]), takes their
//! completions out of `poll` and queues them in [`Routes`] for the host
//! ([`Routes::next`]). Everything else passes through, streams included.
//!
//! `Browser` owns a `Routes`, and `net!` wraps the stack in a `RouteNet`.

use std::collections::{HashSet, VecDeque};

use crate::blob::BlobStore;
use crate::dom::{EngineNet, StoreNet};
use crate::net::{Message, Net, NetError, ReqId, Request, Response, StreamEvent, StreamKind};

type Completion = (ReqId, Result<Response, NetError>);

/// The host's requests in flight and its finished ones.
#[derive(Default)]
pub(crate) struct Routes {
    /// Ids the host asked for. Wire and cache hand back the id `fetch` returned, also across
    /// redirects, so it stays the key until the completion.
    host: HashSet<ReqId>,
    done: VecDeque<Completion>,
}

impl Routes {
    /// The next finished host request.
    pub fn next(&mut self) -> Option<Completion> {
        self.done.pop_front()
    }

    /// Whether host requests are in flight or waiting to be taken.
    #[cfg(test)]
    pub fn is_idle(&self) -> bool {
        self.host.is_empty() && self.done.is_empty()
    }

    /// Forget all host requests (a navigation: the script host is gone). In-flight ones
    /// are cancelled through `net`.
    pub fn clear<N: Net + ?Sized>(&mut self, net: &mut N) {
        for id in self.host.drain() {
            net.cancel(id);
        }
        self.done.clear();
    }
}

pub(crate) struct RouteNet<'a, N: Net + ?Sized> {
    pub routes: &'a mut Routes,
    pub net: &'a mut N,
}

impl<N: Net + ?Sized> RouteNet<'_, N> {
    /// Start a request for the host; its completion arrives in [`Routes::next`] and never
    /// in `poll`.
    pub fn fetch_host(&mut self, request: Request) -> ReqId {
        let id = self.net.fetch(request);
        self.routes.host.insert(id);
        id
    }
}

impl<N: Net + ?Sized> Net for RouteNet<'_, N> {
    fn fetch(&mut self, request: Request) -> ReqId {
        self.net.fetch(request)
    }

    fn poll(&mut self) -> Option<Completion> {
        loop {
            let (id, result) = self.net.poll()?;
            if self.routes.host.remove(&id) {
                self.routes.done.push_back((id, result));
            } else {
                return Some((id, result));
            }
        }
    }

    fn cancel(&mut self, id: ReqId) {
        // Both a pending request and one whose completion was not taken yet.
        self.routes.host.remove(&id);
        self.routes.done.retain(|(i, _)| *i != id);
        self.net.cancel(id);
    }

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
        self.net.held_bytes() + crate::net::queued_bytes(self.routes.done.iter().map(|(_, r)| r))
    }
}

impl<N: StoreNet + ?Sized> EngineNet for RouteNet<'_, N> {
    fn store(&mut self) -> &mut dyn BlobStore {
        self.net.store()
    }

    fn fetch_host(&mut self, request: Request) -> ReqId {
        RouteNet::fetch_host(self, request)
    }

    fn next_host(&mut self) -> Option<Completion> {
        self.routes.next()
    }

    fn clear_host(&mut self) {
        self.routes.clear(&mut *self.net);
    }

    fn host_requests(&self) -> usize {
        self.routes.host.len() + self.routes.done.len()
    }

    fn jar(&mut self) -> Option<(&mut crate::cookies::Jar, u64)> {
        self.net.jar()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cookies::Jar;
    use crate::fixture::FixtureNet;
    use crate::wire::{Wire, WireNet};

    #[test]
    fn host_completions_leave_the_engine_poll() {
        let mut inner = FixtureNet::new();
        inner
            .page("http://a/doc", 200, &[], b"doc")
            .page("http://a/api", 200, &[], b"api")
            .hang("http://a/slow");
        let mut wire = Wire::new(Jar::new(50, 65536));
        let mut routes = Routes::default();
        let mut wired = WireNet {
            wire: &mut wire,
            net: &mut inner,
        };
        let mut net = RouteNet {
            routes: &mut routes,
            net: &mut wired,
        };
        let host = net.fetch_host(Request::get("http://a/api", 10));
        let engine = net.fetch(Request::get("http://a/doc", 10));
        let slow = net.fetch_host(Request::get("http://a/slow", 10));
        // The engine sees its own completion only.
        let (id, r) = net.poll().unwrap();
        assert_eq!((id, r.unwrap().body), (engine, b"doc".to_vec()));
        assert!(net.poll().is_none());
        let (id, r) = routes.next().unwrap();
        assert_eq!((id, r.unwrap().body), (host, b"api".to_vec()));
        assert!(routes.next().is_none());
        // A hung host request keeps the routes busy until it is cancelled.
        assert!(!routes.is_idle());
        let mut net = RouteNet {
            routes: &mut routes,
            net: &mut wired,
        };
        net.cancel(slow);
        assert!(routes.is_idle());
    }

    #[test]
    fn a_cancelled_completion_is_not_delivered() {
        let mut inner = FixtureNet::new();
        inner.page("http://a/api", 200, &[], b"api");
        let mut routes = Routes::default();
        let mut net = RouteNet {
            routes: &mut routes,
            net: &mut inner,
        };
        let id = net.fetch_host(Request::get("http://a/api", 10));
        assert!(net.poll().is_none());
        net.cancel(id);
        assert!(routes.next().is_none());
        // `clear` cancels what is still in flight.
        let mut inner = FixtureNet::new();
        inner.hang("http://a/slow");
        let mut net = RouteNet {
            routes: &mut routes,
            net: &mut inner,
        };
        let id = net.fetch_host(Request::get("http://a/slow", 10));
        routes.clear(&mut inner);
        assert_eq!(inner.cancelled, vec![id]);
        assert!(routes.is_idle());
    }
}
