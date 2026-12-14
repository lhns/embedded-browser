//! A [`BlobStore`] that lives on a thread of its own and is called through a channel. For a
//! store on ESP flash: ESP-IDF aborts a flash write made from a task whose stack is in PSRAM
//! (the engine thread's is), so the store runs on a small internal-stack thread, and the engine
//! thread only waits for its answers. The store is built on that thread (`FolderStore` is not
//! `Send`).
//!
//! Costs a copy: a value is copied into the request (bounded by `max_value`, larger ones are
//! refused before copying) and out of the answer. A dead worker is a miss, as any failing store.

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{Sender, channel};
use std::thread;

use crate::blob::{BlobStore, Class, Lookup, PinnedBlob, Put};

enum Req {
    Get(String, Sender<Lookup<Vec<u8>>>),
    Put(String, Vec<u8>, Class, Sender<Put>),
    Remove(String),
    Pin(String, Sender<Lookup<(u64, u64)>>),
    Read(u64, u64, usize, Sender<Option<Vec<u8>>>),
    Unpin(u64),
}

pub struct ThreadStore {
    tx: Sender<Req>,
    max_value: u64,
    /// Bytes of values copied into a request the worker has not finished with (added before the
    /// request is sent, taken off after the worker freed the copy).
    inflight: Arc<AtomicUsize>,
    /// The store's own held bytes (its index), as the worker saw them after its last request.
    index: Arc<AtomicUsize>,
}

impl ThreadStore {
    /// Runs `make()` on a new thread from `builder` and serves the store it returns; `put`s of
    /// more than `max_value` bytes are refused (the store's cap, or less).
    pub fn spawn<S, F>(builder: thread::Builder, max_value: u64, make: F) -> io::Result<Self>
    where
        S: BlobStore,
        F: FnOnce() -> S + Send + 'static,
    {
        let (tx, rx) = channel::<Req>();
        let inflight = Arc::new(AtomicUsize::new(0));
        let index = Arc::new(AtomicUsize::new(0));
        let (work, kept) = (inflight.clone(), index.clone());
        builder.spawn(move || {
            let mut store = make();
            kept.store(store.held_bytes(), Relaxed);
            let mut pins: HashMap<u64, Box<dyn PinnedBlob>> = HashMap::new();
            let mut next_pin = 0u64;
            // Ends when the last sender (the store and its pins) is gone.
            for req in rx {
                match req {
                    Req::Get(k, r) => {
                        let _ = r.send(store.lookup(&k));
                    }
                    Req::Put(k, v, c, r) => {
                        let (n, put) = (v.len(), store.put(&k, &v, c));
                        // Uncounted before it is freed: a reader sees the copy held, or in
                        // neither place, never in both (which would lower its base for good).
                        work.fetch_sub(n, Relaxed);
                        drop(v);
                        kept.store(store.held_bytes(), Relaxed);
                        let _ = r.send(put);
                    }
                    Req::Remove(k) => {
                        store.remove(&k);
                        kept.store(store.held_bytes(), Relaxed);
                    }
                    Req::Pin(k, r) => {
                        let pin = match store.lookup_pin(&k) {
                            Lookup::Found(p) => {
                                next_pin += 1;
                                let len = p.len();
                                pins.insert(next_pin, p);
                                Lookup::Found((next_pin, len))
                            }
                            Lookup::Missing => Lookup::Missing,
                            Lookup::Error => Lookup::Error,
                        };
                        let _ = r.send(pin);
                    }
                    Req::Read(id, offset, len, r) => {
                        let data = pins.get_mut(&id).and_then(|p| {
                            let mut buf = vec![0u8; len];
                            p.read_at(offset, &mut buf).then_some(buf)
                        });
                        let _ = r.send(data);
                    }
                    Req::Unpin(id) => {
                        pins.remove(&id);
                    }
                }
            }
        })?;
        Ok(Self {
            tx,
            max_value,
            inflight,
            index,
        })
    }

    fn call<T>(&self, req: impl FnOnce(Sender<T>) -> Req) -> Option<T> {
        let (tx, rx) = channel();
        self.tx.send(req(tx)).ok()?;
        rx.recv().ok()
    }
}

impl BlobStore for ThreadStore {
    fn get(&mut self, key: &str) -> Option<Vec<u8>> {
        self.lookup(key).found()
    }

    /// A dead worker is an error.
    fn lookup(&mut self, key: &str) -> Lookup<Vec<u8>> {
        self.call(|r| Req::Get(key.to_owned(), r))
            .unwrap_or(Lookup::Error)
    }

    fn put(&mut self, key: &str, value: &[u8], class: Class) -> Put {
        self.put_parts(key, &[value], class)
    }

    fn put_parts(&mut self, key: &str, parts: &[&[u8]], class: Class) -> Put {
        let len: usize = parts.iter().map(|p| p.len()).sum();
        if len as u64 > self.max_value {
            return Put::Full;
        }
        // One copy of the value, made with a reservation that can fail: a value that does not
        // fit in RAM is refused instead of aborting the program.
        let mut buf = Vec::new();
        if buf.try_reserve_exact(len).is_err() {
            return Put::Full;
        }
        for p in parts {
            buf.extend_from_slice(p);
        }
        self.inflight.fetch_add(len, Relaxed);
        let put = self.call(|r| Req::Put(key.to_owned(), buf, class, r));
        if put.is_none() {
            // The worker is gone: the copy went with its channel.
            self.inflight.fetch_sub(len, Relaxed);
        }
        put.unwrap_or(Put::Failed)
    }

    fn held_bytes(&self) -> usize {
        self.inflight.load(Relaxed) + self.index.load(Relaxed)
    }

    fn in_flight_bytes(&self) -> usize {
        self.inflight.load(Relaxed)
    }

    fn remove(&mut self, key: &str) {
        let _ = self.tx.send(Req::Remove(key.to_owned()));
    }

    fn pin(&mut self, key: &str) -> Option<Box<dyn PinnedBlob>> {
        self.lookup_pin(key).found()
    }

    fn lookup_pin(&mut self, key: &str) -> Lookup<Box<dyn PinnedBlob>> {
        match self.call(|r| Req::Pin(key.to_owned(), r)) {
            Some(Lookup::Found((id, len))) => Lookup::Found(Box::new(RemotePin {
                tx: self.tx.clone(),
                id,
                len,
            })),
            Some(Lookup::Missing) => Lookup::Missing,
            Some(Lookup::Error) | None => Lookup::Error,
        }
    }
}

struct RemotePin {
    tx: Sender<Req>,
    id: u64,
    len: u64,
}

impl PinnedBlob for RemotePin {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> bool {
        let (tx, rx) = channel();
        if self
            .tx
            .send(Req::Read(self.id, offset, buf.len(), tx))
            .is_err()
        {
            return false;
        }
        match rx.recv() {
            Ok(Some(data)) if data.len() == buf.len() => {
                buf.copy_from_slice(&data);
                true
            }
            _ => false,
        }
    }
}

impl Drop for RemotePin {
    fn drop(&mut self) {
        let _ = self.tx.send(Req::Unpin(self.id));
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    type Map = Rc<RefCell<HashMap<String, Vec<u8>>>>;

    /// A store with pins that refuses to replace a pinned key, as `FolderStore` does.
    #[derive(Default)]
    struct Mem(Map, Rc<RefCell<Vec<String>>>);

    struct MemPin(Vec<u8>, Rc<RefCell<Vec<String>>>, String);

    impl PinnedBlob for MemPin {
        fn len(&self) -> u64 {
            self.0.len() as u64
        }
        fn read_at(&mut self, o: u64, buf: &mut [u8]) -> bool {
            let o = o as usize;
            self.0
                .get(o..o + buf.len())
                .map(|s| buf.copy_from_slice(s))
                .is_some()
        }
    }

    impl Drop for MemPin {
        fn drop(&mut self) {
            self.1.borrow_mut().retain(|k| *k != self.2);
        }
    }

    impl BlobStore for Mem {
        fn get(&mut self, key: &str) -> Option<Vec<u8>> {
            self.0.borrow().get(key).cloned()
        }
        fn put(&mut self, key: &str, value: &[u8], _class: Class) -> Put {
            if self.1.borrow().iter().any(|k| k == key) {
                return Put::Full;
            }
            self.0.borrow_mut().insert(key.into(), value.into());
            Put::Stored
        }
        fn remove(&mut self, key: &str) {
            self.0.borrow_mut().remove(key);
        }
        fn pin(&mut self, key: &str) -> Option<Box<dyn PinnedBlob>> {
            let v = self.get(key)?;
            self.1.borrow_mut().push(key.into());
            Some(Box::new(MemPin(v, self.1.clone(), key.into())))
        }
    }

    fn spawn(max: u64) -> ThreadStore {
        ThreadStore::spawn(thread::Builder::new(), max, Mem::default).unwrap()
    }

    #[test]
    fn calls_reach_a_store_on_its_own_thread() {
        let mut s = spawn(100);
        assert!(s.put("a", b"hello", Class::Cache).stored());
        assert!(
            s.put_parts("b", &[b"two ", b"parts"], Class::Cache)
                .stored()
        );
        assert_eq!(s.get("a").as_deref(), Some(&b"hello"[..]));
        assert_eq!(s.get("b").as_deref(), Some(&b"two parts"[..]));
        s.remove("a");
        assert!(s.get("a").is_none());
    }

    #[test]
    fn the_copy_of_a_put_is_in_flight_until_the_worker_has_freed_it() {
        let mut s = spawn(100);
        assert!(s.put("a", b"hello", Class::Cache).stored());
        assert_eq!(s.in_flight_bytes(), 0, "released with the answer");
        assert!(s.put("a", &[0u8; 101], Class::Cache) == Put::Full);
        assert_eq!(s.in_flight_bytes(), 0, "a refused put copies nothing");
    }

    #[test]
    fn a_value_over_the_maximum_is_refused_before_it_is_copied() {
        let mut s = spawn(4);
        assert_eq!(s.put("a", b"12345", Class::Cache), Put::Full);
        assert!(s.put("a", b"1234", Class::Cache).stored());
    }

    #[test]
    fn a_pin_reads_ranges_and_holds_its_key_until_it_drops() {
        let mut s = spawn(100);
        assert!(s.put("a", b"0123456789", Class::Cache).stored());
        let mut p = s.pin("a").expect("pin");
        assert_eq!(p.len(), 10);
        let mut b = [0u8; 4];
        assert!(p.read_at(3, &mut b));
        assert_eq!(&b, b"3456");
        assert!(!p.read_at(8, &mut b));
        assert!(!s.put("a", b"new", Class::Cache).stored(), "pinned");
        drop(p);
        assert!(s.put("a", b"new", Class::Cache).stored(), "released");
        assert!(s.pin("zz").is_none());
    }
}
