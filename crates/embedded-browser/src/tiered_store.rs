//! One [`BlobStore`] over an ordered list of tiers (ADR 0024): the SD card first, then a flash
//! partition, or whatever the board has. The consumers see one store; which tier holds a value
//! is this layer's business.
//!
//! - `get` and `pin` return the **newest** copy among the tiers that have the key.
//! - `put` goes to the first tier that accepts it, then the key is removed from every other
//!   tier, so a value lives in one tier.
//! - `remove` goes to all tiers.
//! - A tier that fails is a miss and the next one answers: a card pulled mid-run costs the
//!   cache, nothing else. RAM is not a tier: a RAM cache would spend the memory the store is
//!   there to free; the consumers keep their own RAM fallback when no tier accepts.
//!
//! **Newest wins across boots.** Some keys are fixed names with changing values (HTTP cache,
//! `localStorage`). Booted without the card, a new value goes to flash; the card then returns
//! with the old one. So every entry carries a stamp: a 12-byte header (`EBT1` and a `u64`
//! sequence number) that this layer adds and strips. Stamps come from one counter that is saved
//! in every tier as a high-water mark, a block ahead (one small write per [`STAMP_BLOCK`]
//! puts), so a boot continues above every stamp any tier has seen. Stale copies found on a
//! lookup are removed. Entries without the header (an older layout) are misses.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::blob::{BlobStore, Class, PinnedBlob, Put};

const MAGIC: &[u8; 4] = b"EBT1";
const HEADER: usize = 12;
/// The counter's high-water mark, kept raw (no header) in every tier.
const SEQ_KEY: &str = "tier.seq";
/// Stamps reserved per write of the high-water mark.
pub const STAMP_BLOCK: u64 = 1024;
/// Keys remembered by tier.
const LOCATED_MAX: usize = 512;
/// How long a tier that failed is left alone before the next call tries it again.
pub const RETRY: Duration = Duration::from_secs(30);

pub struct TieredStore {
    tiers: Vec<Box<dyn BlobStore>>,
    /// The next stamp; every stamp below `limit` is saved as possibly issued.
    next: u64,
    limit: u64,
    /// The tier holding the newest copy of each key looked up or written this run, by a hash of
    /// the key (a collision costs a miss in the wrong tier and a new lookup): 16 bytes a
    /// bucket; a lookup cache only, emptied at [`LOCATED_MAX`] keys (the next lookup of a key
    /// asks the tiers again), so it never holds more than 17 KB of buckets.
    located: HashMap<u64, u8>,
    /// Per tier, until when it is skipped: set when a write fails (a pulled card) or a copy the
    /// layer had located cannot be read. A dead card can take long to fail, so it is not asked on
    /// every call; after [`RETRY`] the next call probes it again.
    down: Vec<Option<Instant>>,
    retry: Duration,
}

impl TieredStore {
    /// `tiers` in order of preference.
    pub fn new(mut tiers: Vec<Box<dyn BlobStore>>) -> Self {
        let next = tiers
            .iter_mut()
            .filter_map(|t| t.get(SEQ_KEY))
            .filter_map(|v| Some(u64::from_le_bytes(v.try_into().ok()?)))
            .max()
            .unwrap_or(0)
            .max(1);
        Self {
            down: vec![None; tiers.len()],
            tiers,
            next,
            limit: next,
            located: HashMap::new(),
            retry: RETRY,
        }
    }

    /// How long a failed tier is skipped (default [`RETRY`]).
    pub fn with_retry(mut self, retry: Duration) -> Self {
        self.retry = retry;
        self
    }

    fn mark_down(&mut self, i: usize) {
        self.down[i] = Some(Instant::now() + self.retry);
        self.located.retain(|_, &mut t| usize::from(t) != i);
    }

    /// The tiers to skip now: those marked down whose time has not come. One whose time has
    /// come is cleared, so this call probes it.
    fn skipped(&mut self) -> Vec<bool> {
        let now = Instant::now();
        self.down
            .iter_mut()
            .map(|d| match *d {
                Some(until) if now < until => true,
                Some(_) => {
                    *d = None;
                    false
                }
                None => false,
            })
            .collect()
    }

    fn stamp(&mut self) -> u64 {
        if self.next >= self.limit {
            self.limit = self.next + STAMP_BLOCK;
            let mark = self.limit.to_le_bytes();
            let skip = self.skipped();
            for (i, &skipped) in skip.iter().enumerate() {
                if !skipped && self.tiers[i].put(SEQ_KEY, &mark, Class::Data) == Put::Failed {
                    self.mark_down(i);
                }
            }
        }
        self.next += 1;
        self.next - 1
    }

    /// The stamp of `key` in tier `i`, read from its first bytes.
    fn stamp_in(&mut self, i: usize, key: &str) -> Option<u64> {
        let t = &mut self.tiers[i];
        let mut h = [0u8; HEADER];
        match t.pin(key) {
            Some(mut p) => (p.len() >= HEADER as u64 && p.read_at(0, &mut h)).then_some(())?,
            None => h.copy_from_slice(t.get(key)?.get(..HEADER)?),
        }
        parse(&h)
    }

    fn remember(&mut self, key: &str, tier: usize) {
        if self.located.len() >= LOCATED_MAX {
            self.located.clear();
        }
        self.located.insert(hash(key), tier as u8);
    }

    /// The tier with the newest copy of `key` among those not in `skip`; the stale copies in
    /// the others are removed.
    fn locate(&mut self, key: &str, skip: &[bool]) -> Option<usize> {
        if let Some(i) = self
            .located
            .get(&hash(key))
            .map(|&i| usize::from(i))
            .filter(|&i| !skip[i])
        {
            return Some(i);
        }
        if self.tiers.len() == 1 {
            return (!skip[0]).then_some(0);
        }
        let mut found = Vec::new();
        for i in (0..self.tiers.len()).filter(|&i| !skip[i]) {
            if let Some(stamp) = self.stamp_in(i, key) {
                found.push((i, stamp));
            }
        }
        // The earliest tier among equal stamps.
        let &(winner, stamp) = found.iter().max_by_key(|&&(i, s)| (s, usize::MAX - i))?;
        for &(i, _) in found.iter().filter(|&&(i, _)| i != winner) {
            self.tiers[i].remove(key);
        }
        self.next = self.next.max(stamp + 1);
        self.remember(key, winner);
        Some(winner)
    }
}

fn hash(key: &str) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    key.hash(&mut h);
    h.finish()
}

fn parse(h: &[u8]) -> Option<u64> {
    (h.get(..4)? == MAGIC).then_some(())?;
    Some(u64::from_le_bytes(h.get(4..HEADER)?.try_into().ok()?))
}

impl BlobStore for TieredStore {
    fn get(&mut self, key: &str) -> Option<Vec<u8>> {
        let mut skip = self.skipped();
        while let Some(i) = self.locate(key, &skip) {
            if let Some(mut v) = self.tiers[i].get(key)
                && parse(&v).is_some()
            {
                v.drain(..HEADER);
                return Some(v);
            }
            self.mark_down(i);
            self.located.remove(&hash(key));
            skip[i] = true;
        }
        None
    }

    fn put(&mut self, key: &str, value: &[u8], class: Class) -> Put {
        self.put_parts(key, &[value], class)
    }

    fn put_parts(&mut self, key: &str, parts: &[&[u8]], class: Class) -> Put {
        let mut header = [0u8; HEADER];
        header[..4].copy_from_slice(MAGIC);
        header[4..].copy_from_slice(&self.stamp().to_le_bytes());
        let mut all: Vec<&[u8]> = Vec::with_capacity(parts.len() + 1);
        all.push(&header);
        all.extend_from_slice(parts);
        // The first tier that is working decides: a tier that is merely full evicts for the
        // put (the store's class order) and is not skipped, so flash only sees what the card
        // cannot take for being missing or failing.
        let mut kept = None;
        let skip = self.skipped();
        for i in (0..self.tiers.len()).filter(|&i| !skip[i]) {
            match self.tiers[i].put_parts(key, &all, class) {
                Put::Stored => {
                    kept = Some(i);
                    break;
                }
                Put::Full => return Put::Full,
                Put::Failed => self.mark_down(i),
            }
        }
        let Some(kept) = kept else {
            return Put::Failed;
        };
        for i in (0..self.tiers.len()).filter(|&i| i != kept && !skip[i]) {
            self.tiers[i].remove(key);
        }
        self.remember(key, kept);
        Put::Stored
    }

    fn remove(&mut self, key: &str) {
        self.located.remove(&hash(key));
        let skip = self.skipped();
        for i in (0..self.tiers.len()).filter(|&i| !skip[i]) {
            self.tiers[i].remove(key);
        }
    }

    fn pin(&mut self, key: &str) -> Option<Box<dyn PinnedBlob>> {
        let mut skip = self.skipped();
        while let Some(i) = self.locate(key, &skip) {
            // A tier that cannot pin at all says so with `None`, which is not a failure; one
            // that pins and then cannot read the header is.
            if let Some(mut p) = self.tiers[i].pin(key) {
                let mut h = [0u8; HEADER];
                if p.len() >= HEADER as u64 && p.read_at(0, &mut h) {
                    if parse(&h).is_some() {
                        return Some(Box::new(Shifted(p)));
                    }
                } else {
                    self.mark_down(i);
                }
            }
            self.located.remove(&hash(key));
            skip[i] = true;
        }
        None
    }

    fn enabled(&self) -> bool {
        self.tiers.iter().any(|t| t.enabled())
    }
}

/// A tier's pinned entry without its header.
struct Shifted(Box<dyn PinnedBlob>);

impl PinnedBlob for Shifted {
    fn len(&self) -> u64 {
        self.0.len() - HEADER as u64
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> bool {
        offset
            .checked_add(HEADER as u64)
            .is_some_and(|o| self.0.read_at(o, buf))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use super::*;

    /// A tier in RAM that the test keeps a handle on: it can be taken down (every call
    /// fails, as a pulled card) or made to refuse writes (full).
    #[derive(Clone, Default)]
    struct Tier {
        map: Rc<RefCell<HashMap<String, Vec<u8>>>>,
        down: Rc<Cell<bool>>,
        full: Rc<Cell<bool>>,
        pins: bool,
        /// Calls made to the tier, of any kind.
        calls: Rc<Cell<u32>>,
    }

    struct MemPin(Vec<u8>);

    impl PinnedBlob for MemPin {
        fn len(&self) -> u64 {
            self.0.len() as u64
        }
        fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> bool {
            let o = offset as usize;
            self.0
                .get(o..o + buf.len())
                .map(|s| buf.copy_from_slice(s))
                .is_some()
        }
    }

    impl BlobStore for Tier {
        fn get(&mut self, key: &str) -> Option<Vec<u8>> {
            self.calls.set(self.calls.get() + 1);
            (!self.down.get()).then(|| self.map.borrow().get(key).cloned())?
        }
        fn put(&mut self, key: &str, value: &[u8], _class: Class) -> Put {
            self.calls.set(self.calls.get() + 1);
            if self.down.get() {
                return Put::Failed;
            }
            if self.full.get() {
                return Put::Full;
            }
            self.map.borrow_mut().insert(key.into(), value.into());
            Put::Stored
        }
        fn remove(&mut self, key: &str) {
            self.calls.set(self.calls.get() + 1);
            if !self.down.get() {
                self.map.borrow_mut().remove(key);
            }
        }
        fn pin(&mut self, key: &str) -> Option<Box<dyn PinnedBlob>> {
            self.calls.set(self.calls.get() + 1);
            if !self.pins {
                return None;
            }
            self.get(key).map(|v| Box::new(MemPin(v)) as _)
        }
    }

    fn pair() -> (Tier, Tier) {
        let sd = Tier {
            pins: true,
            ..Tier::default()
        };
        (sd, Tier::default())
    }

    fn store(sd: &Tier, flash: &Tier) -> TieredStore {
        TieredStore::new(vec![Box::new(sd.clone()), Box::new(flash.clone())])
    }

    fn has(t: &Tier, key: &str) -> bool {
        t.map.borrow().contains_key(key)
    }

    #[test]
    fn a_value_goes_to_the_first_tier_and_only_there() {
        let (sd, flash) = pair();
        let mut s = store(&sd, &flash);
        flash.map.borrow_mut().insert("k".into(), b"raw".to_vec());
        assert!(s.put("k", b"v1", Class::Cache).stored());
        assert!(has(&sd, "k") && !has(&flash, "k"));
        assert_eq!(s.get("k").as_deref(), Some(&b"v1"[..]));
        s.remove("k");
        assert!(!has(&sd, "k") && s.get("k").is_none());
    }

    #[test]
    fn a_failing_tier_falls_through_but_a_full_one_does_not_spill() {
        let (sd, flash) = pair();
        let mut s = store(&sd, &flash).with_retry(Duration::ZERO);
        // A card that is full evicts on the card (its own business); flash is left alone.
        sd.full.set(true);
        assert_eq!(s.put("k", b"a", Class::Cache), Put::Full);
        assert!(!has(&flash, "k") && !has(&sd, "k"));
        // A card that fails (pulled): flash takes it.
        sd.full.set(false);
        sd.down.set(true);
        assert!(s.put("j", b"b", Class::Cache).stored());
        assert!(has(&flash, "j"));
        flash.down.set(true);
        assert_eq!(s.put("i", b"c", Class::Cache), Put::Failed, "no tier works");
        flash.down.set(false);
        assert_eq!(s.get("j").as_deref(), Some(&b"b"[..]));
    }

    #[test]
    fn a_tier_that_fails_on_read_is_a_miss_and_the_next_answers() {
        let (sd, flash) = pair();
        let mut s = store(&sd, &flash);
        assert!(s.put("k", b"v1", Class::Cache).stored());
        // The same key older in flash (the card's removal of it failed once).
        flash.map.borrow_mut().insert("k".into(), tagged(1, b"old"));
        sd.down.set(true);
        let mut s2 = store(&sd, &flash);
        assert_eq!(s2.get("k").as_deref(), Some(&b"old"[..]));
        assert!(s.get("zz").is_none());
    }

    fn tagged(stamp: u64, v: &[u8]) -> Vec<u8> {
        [&MAGIC[..], &stamp.to_le_bytes(), v].concat()
    }

    #[test]
    fn the_newest_copy_wins_after_the_card_comes_back() {
        let (sd, flash) = pair();
        // Boot 1, card in: K = v1 on the card.
        let mut s = store(&sd, &flash);
        assert!(s.put("k", b"v1", Class::Cache).stored());
        drop(s);
        // Boot 2, no card: K = v2 in flash.
        sd.down.set(true);
        let mut s = store(&sd, &flash);
        assert!(s.put("k", b"v2", Class::Cache).stored());
        assert!(has(&flash, "k"));
        drop(s);
        // Boot 3, card back with v1: v2 wins and v1 goes.
        sd.down.set(false);
        assert!(has(&sd, "k"));
        let mut s = store(&sd, &flash);
        assert_eq!(s.get("k").as_deref(), Some(&b"v2"[..]));
        assert!(!has(&sd, "k"), "the stale copy is removed");
    }

    #[test]
    fn a_pin_sees_the_newest_copy_without_the_header() {
        let (sd, mut flash) = pair();
        flash.pins = true;
        let mut s = store(&sd, &flash);
        s.put("k", b"old value", Class::Cache);
        drop(s);
        sd.down.set(true);
        let mut s = store(&sd, &flash);
        s.put("k", b"new!", Class::Cache);
        drop(s);
        sd.down.set(false);
        let mut s = store(&sd, &flash);
        let mut p = s.pin("k").expect("pinned");
        assert_eq!(p.len(), 4);
        let mut b = [0u8; 3];
        assert!(p.read_at(1, &mut b));
        assert_eq!(&b, b"ew!");
        assert!(!p.read_at(2, &mut b), "past the end");
    }

    #[test]
    fn stamps_continue_above_every_tier_across_boots() {
        let (sd, flash) = pair();
        let mut s = store(&sd, &flash);
        for i in 0..5 {
            s.put(&format!("k{i}"), b"x", Class::Cache);
        }
        let used = s.next;
        drop(s);
        // Only flash survives: its high-water mark is above every stamp issued.
        let s = TieredStore::new(vec![Box::new(flash.clone())]);
        assert!(s.next >= used);
        // A later boot with just the card sees the same.
        let s = TieredStore::new(vec![Box::new(sd.clone())]);
        assert!(s.next >= used);
    }

    #[test]
    fn entries_without_the_header_are_misses() {
        let (sd, flash) = pair();
        sd.map
            .borrow_mut()
            .insert("k".into(), b"legacy bytes!".to_vec());
        let mut s = store(&sd, &flash);
        assert!(s.get("k").is_none() && s.pin("k").is_none());
        let mut one = TieredStore::new(vec![Box::new(sd.clone())]);
        assert!(one.get("k").is_none());
    }

    #[test]
    fn enabled_follows_the_tiers() {
        assert!(!TieredStore::new(vec![]).enabled());
        assert!(!TieredStore::new(vec![Box::new(crate::NoStore)]).enabled());
        let (sd, flash) = pair();
        assert!(store(&sd, &flash).enabled());
    }

    #[test]
    fn the_lookup_cache_is_bounded() {
        let (sd, flash) = pair();
        let mut s = store(&sd, &flash);
        for i in 0..(LOCATED_MAX * 3) {
            s.put(&format!("k{i}"), b"x", Class::Cache);
        }
        assert!(s.located.len() <= LOCATED_MAX);
        assert_eq!(
            s.get("k0").as_deref(),
            Some(&b"x"[..]),
            "found again by asking the tiers"
        );
    }

    #[test]
    fn a_failed_tier_is_skipped_and_probed_again_after_the_backoff() {
        let (sd, flash) = pair();
        let mut s = store(&sd, &flash).with_retry(Duration::from_secs(3600));
        assert!(s.put("a", b"1", Class::Cache).stored());
        sd.down.set(true);
        // The first write to the dead card fails and marks it down; flash takes it.
        assert!(s.put("b", b"2", Class::Cache).stored());
        let calls = sd.calls.get();
        // Reads, pins, writes and removes no longer touch the card.
        assert_eq!(s.get("b").as_deref(), Some(&b"2"[..]));
        assert!(s.get("zz").is_none());
        assert!(s.pin("b").is_none());
        assert!(s.put("c", b"3", Class::Cache).stored());
        s.remove("c");
        assert_eq!(sd.calls.get(), calls, "a dead tier is not asked again");
        // With no backoff the card is asked again, and answers once it is back.
        let mut s = store(&sd, &flash).with_retry(Duration::ZERO);
        assert!(s.put("d", b"4", Class::Cache).stored());
        let failed = sd.calls.get();
        assert!(failed > calls);
        sd.down.set(false);
        assert!(s.put("e", b"5", Class::Cache).stored());
        assert!(has(&sd, "e"), "back on the card after the backoff");
    }

    #[test]
    fn a_read_that_fails_after_a_scan_found_the_copy_marks_the_tier_down() {
        let (sd, flash) = pair();
        let mut s = store(&sd, &flash).with_retry(Duration::from_secs(3600));
        assert!(s.put("a", b"1", Class::Cache).stored());
        sd.down.set(true);
        assert!(s.get("a").is_none());
        let calls = sd.calls.get();
        assert!(s.get("a").is_none());
        assert_eq!(sd.calls.get(), calls);
    }
}
