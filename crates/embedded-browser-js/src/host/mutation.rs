//! `MutationObserver` (docs/js/web-apis.md): the core records what the page's writes change
//! ([`Dom::record_mutations`]); the host matches the records to registrations and delivers
//! them from a microtask.
//!
//! - **Recording** is on while a registration exists. Every bound call ends in [`checkpoint`]
//!   (through `wc::reactions`, the choke point the table's trampolines share), which takes the
//!   core's records, matches each to the observers (a registration's target, or with `subtree`
//!   an ancestor of the record's target, not past a shadow root) and queues a `MutationRecord`
//!   object for each interested observer. With no observer the call pays one flag check.
//! - **Delivery** is one microtask (the page's original `queueMicrotask`) queued when a queue
//!   turns non-empty: each observer with records, in creation order, gets one callback with
//!   its records. Records made by a callback queue the next microtask.
//! - **Caps:** [`MAX_REGISTRATIONS`] over the page (past it `observe` logs once and ignores),
//!   [`MAX_RECORDS`] queued records and [`MAX_RECORD_NODES`] nodes they name per observer (past
//!   either the oldest records are dropped, with one warning until the queue is delivered).
//!   Registrations, observers and queued records are charged to the JS meter; the records'
//!   objects are on the JS heap.
//! - **Lifetime:** a registration keeps its observer alive through its target: the observer's
//!   object is a property of the target wrapper's data ([`link`]), so the callback's closure over
//!   the target forms a cycle the collector frees once the target is removed and unreferenced.
//!   The host roots the object ([`Observer::this`]) only while records are queued or delivered.
//! - **Quiet:** the host's own writes (the shim's containers and styles) run in [`quiet`], so
//!   they are not recorded.
//!
//! No host state stays borrowed while JS runs; records are made with defined properties.
//!
//! Gaps: no transient registrations (a node moved out of an observed subtree stops being
//! observed at once, where the spec keeps its records until delivery); `append`, `replaceWith`
//! and the like make a record per node; the engine's own changes (the network parser, a user's
//! typing) are not recorded.

use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;

use embedded_browser::{Dom, JsMeter, LogLevel, Mutation, NodeHandle};
use rquickjs::function::This;
use rquickjs::{Array, Ctx, Error, Exception, Function, Object, Persistent, Value};

type Result<T, E = rquickjs::Error> = std::result::Result<T, E>;

use super::Shared;
use super::bind::{self, If, Keep, On, shared, undefined};
use super::events;
use super::node::{self, Wrapper};
use super::observe;
use super::table::{self, Argv, Member};

/// Registrations the page keeps, over all observers.
pub(crate) const MAX_REGISTRATIONS: usize = 1024;
/// Names in one registration's `attributeFilter`; more are ignored.
const MAX_FILTER: usize = 64;
/// Bytes of one `attributeFilter` name; longer names are ignored.
const MAX_FILTER_NAME: usize = 256;
/// Records one observer queues.
pub(crate) const MAX_RECORDS: usize = 1024;
/// Nodes the records one observer queues name (added and removed).
pub(crate) const MAX_RECORD_NODES: usize = 16_384;
/// What a registration, an observer and a queued record cost outside the JS heap.
const REG_BYTES: usize = 2 * std::mem::size_of::<Reg>();
const OBSERVER_BYTES: usize = 2 * std::mem::size_of::<Observer>();
/// A queued record: its slot, plus the object (header and ten properties) the page's heap
/// holds for it, and per node the entry in the shared `addedNodes`/`removedNodes` lists.
const RECORD_BYTES: usize = 2 * std::mem::size_of::<Queued>() + 64 + 10 * 16;
const NODE_REF_BYTES: usize = 16;
/// The ids of mutation observers have this bit, so a layout observer's is not taken for one.
pub(crate) const ID_BIT: u32 = 1 << 31;

thread_local! {
    /// Pages on this thread with a registration: with none, [`checkpoint`] is one load.
    static ACTIVE: Cell<u32> = const { Cell::new(0) };
}

/// The page's mutation observers.
#[derive(Default)]
pub(crate) struct Mutations {
    /// Observers with a registration, by id (creation order).
    list: Vec<Observer>,
    next_id: u32,
    regs: usize,
    /// Whether the core records (a registration exists).
    on: bool,
    /// Whether the delivery microtask is queued.
    scheduled: bool,
    /// Whether the registration cap and the core's overflow were logged.
    full: bool,
    flooded: bool,
    /// What the meter was charged for registrations, observers and queued records.
    charged: usize,
    delivered: u64,
    dropped: u64,
    /// Records of the batch the running [`drain`] took from the core, for [`drain_failed`].
    taken: u64,
}

struct Observer {
    id: u32,
    /// The observer's object, rooted only while records wait for delivery (the queue is
    /// non-empty); otherwise the object lives from its targets' wrappers ([`link`]).
    this: Option<Persistent<Value<'static>>>,
    regs: Vec<Reg>,
    queue: VecDeque<Queued>,
    /// Nodes the queued records name, and what they are charged.
    nodes: usize,
    bytes: usize,
    /// Whether the queue's overflow was logged since it was last delivered.
    warned: bool,
}

struct Queued {
    record: Persistent<Object<'static>>,
    nodes: usize,
    bytes: usize,
}

/// What a queued record naming `nodes` nodes is charged.
fn record_bytes(nodes: usize) -> usize {
    RECORD_BYTES + nodes * NODE_REF_BYTES
}

struct Reg {
    node: NodeHandle,
    // No wrapper is kept: the target is held weakly. The observer hangs off the target's
    // wrapper instead ([`link`]). The sweep ([`forget_dead`]) drops the registrations of nodes
    // it frees.
    opts: Opts,
}

#[derive(Clone, Default)]
struct Opts {
    child_list: bool,
    attributes: bool,
    character_data: bool,
    subtree: bool,
    attr_old: bool,
    data_old: bool,
    filter: Option<Vec<String>>,
}

impl Opts {
    fn bytes(&self) -> usize {
        self.filter
            .as_ref()
            .map_or(0, |f| f.iter().map(|n| n.len() + 24).sum())
    }

    /// Whether `m` is wanted, and then whether with its old value.
    fn wants(&self, m: &Mutation) -> Option<bool> {
        match m {
            Mutation::ChildList { .. } => self.child_list.then_some(false),
            Mutation::Attributes { name, .. } => {
                let named = self.filter.as_ref().is_none_or(|f| f.contains(name));
                (self.attributes && named).then_some(self.attr_old)
            }
            Mutation::CharacterData { .. } => self.character_data.then_some(self.data_old),
        }
    }
}

pub(crate) const MEMBERS: &[Member] = &[
    Member::call(On::MutationObs, c"observe", 1, observe_call),
    Member::call(On::MutationObs, c"disconnect", 0, disconnect),
    Member::call(On::MutationObs, c"takeRecords", 0, take_records),
];

// ---- the API ----

/// `new MutationObserver(callback)`.
pub(crate) fn new_mutation<'js>(
    ctx: &Ctx<'js>,
    target: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let id = {
        let mut m = s.mutations.borrow_mut();
        m.next_id = (m.next_id + 1) & !ID_BIT;
        m.next_id | ID_BIT
    };
    Ok(observe::build(ctx, &s, target, args, If::MutationObserver, id)?.into_value())
}

/// The observer's id, a TypeError for anything else.
fn id_of<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<u32> {
    let (_, id) = observe::any_data_of(ctx, this)?;
    match id & ID_BIT != 0 {
        true => Ok(id),
        false => Err(Exception::throw_type(ctx, "not a MutationObserver")),
    }
}

fn parse_options<'js>(ctx: &Ctx<'js>, s: &Shared, v: &Value<'js>) -> Result<Opts> {
    let bad = |m: &str| Exception::throw_type(ctx, m);
    let Some(o) = v.as_object() else {
        return Err(bad(
            "options: childList, attributes or characterData must be true",
        ));
    };
    let flag = |k: &str| -> Result<Option<bool>> {
        let v = table::prop(o, k)?;
        Ok((!v.is_undefined()).then(|| table::truthy(&v)))
    };
    let (child_list, subtree) = (flag("childList")?, flag("subtree")?);
    let (mut attributes, attr_old) = (flag("attributes")?, flag("attributeOldValue")?);
    let (mut character_data, data_old) = (flag("characterData")?, flag("characterDataOldValue")?);
    let filter = table::prop(o, "attributeFilter")?;
    if attributes.is_none() && (attr_old.is_some() || !filter.is_undefined()) {
        attributes = Some(true);
    }
    if character_data.is_none() && data_old.is_some() {
        character_data = Some(true);
    }
    let on = |f: Option<bool>| f == Some(true);
    if !(on(child_list) || on(attributes) || on(character_data)) {
        return Err(bad(
            "options: childList, attributes or characterData must be true",
        ));
    }
    if (on(attr_old) || !filter.is_undefined()) && !on(attributes) {
        return Err(bad("attributeOldValue and attributeFilter need attributes"));
    }
    if on(data_old) && !on(character_data) {
        return Err(bad("characterDataOldValue needs characterData"));
    }
    let filter = match filter {
        v if v.is_undefined() => None,
        v => {
            let Some(a) = v.as_array() else {
                return Err(bad("attributeFilter is not a sequence"));
            };
            let mut names = Vec::new();
            let mut long = false;
            for i in 0..a.len().min(MAX_FILTER) {
                let name = table::to_string(table::item(a, i)?)?;
                if name.len() > MAX_FILTER_NAME {
                    long = true;
                } else {
                    names.push(name);
                }
            }
            if a.len() > MAX_FILTER || long {
                s.log(
                    LogLevel::Warn,
                    format!("js: MutationObserver: attributeFilter past {MAX_FILTER} names or {MAX_FILTER_NAME} bytes a name; the rest ignored"),
                );
            }
            Some(names)
        }
    };
    Ok(Opts {
        child_list: on(child_list),
        attributes: on(attributes),
        character_data: on(character_data),
        subtree: on(subtree),
        attr_old: on(attr_old),
        data_old: on(data_old),
        filter,
    })
}

/// `observe(target, options)`: a second `observe` of the same target replaces its options.
fn observe_call<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let id = id_of(ctx, this)?;
    let el = args.get(0);
    let Some(node) = Wrapper::from_value(&el).ok().and_then(|w| w.borrow().node) else {
        return Err(Exception::throw_type(ctx, "observe: target is not a Node"));
    };
    let opts = parse_options(ctx, &s, &args.get(1))?;
    {
        let mut m = s.mutations.borrow_mut();
        if let Some(o) = m.list.iter_mut().find(|o| o.id == id)
            && let Some(r) = o.regs.iter_mut().find(|r| r.node == node)
        {
            let (old, new) = (r.opts.bytes(), opts.bytes());
            if new > old && !s.meter.fits(new - old) {
                drop(m);
                full(&s);
                return undefined(ctx);
            }
            r.opts = opts;
            m.charged = (m.charged + new).saturating_sub(old);
            s.meter.add(new);
            s.meter.sub(old);
            return undefined(ctx);
        }
    }
    let fresh = !s.mutations.borrow().list.iter().any(|o| o.id == id);
    let bytes = REG_BYTES + opts.bytes() + if fresh { OBSERVER_BYTES } else { 0 };
    // At the cap or short of room: the registrations of targets nothing references go first
    // (a collection frees the cycles through callbacks, the sweep drops the registrations).
    if s.mutations.borrow().regs >= MAX_REGISTRATIONS || !s.meter.fits(bytes) {
        let _ = table::collect_paced(ctx, &s);
        bind::sweep_now(ctx);
    }
    let mut m = s.mutations.borrow_mut();
    if m.regs >= MAX_REGISTRATIONS || !s.meter.fits(bytes) {
        drop(m);
        full(&s);
        return undefined(ctx);
    }
    let reg = Reg { node, opts };
    match m.list.iter_mut().find(|o| o.id == id) {
        Some(o) => o.regs.push(reg),
        None => {
            let at = m.list.partition_point(|o| o.id < id);
            m.list.insert(
                at,
                Observer {
                    id,
                    this: None,
                    regs: vec![reg],
                    queue: VecDeque::new(),
                    nodes: 0,
                    bytes: 0,
                    warned: false,
                },
            );
        }
    }
    m.regs += 1;
    m.charged += bytes;
    s.meter.add(bytes);
    drop(m);
    link(ctx, el.clone(), id, this)?;
    recording(ctx, &s)?;
    undefined(ctx)
}

/// The key under which a target's wrapper keeps observer `id`'s object.
fn link_key(id: u32) -> String {
    format!("mo{id}")
}

/// A registration keeps its observer alive through the target: the observer's object is a
/// property of the target wrapper's data (the wrapper is kept by its tree's anchor), so a
/// live target keeps it, and a removed target nothing references goes with it, callback
/// and all, in one collection (an observer's callback often closes over its target).
fn link<'js>(ctx: &Ctx<'js>, target: Value<'js>, id: u32, observer: &Value<'js>) -> Result<()> {
    let w = Wrapper::from_value(&target)?;
    table::put(&events::data(ctx, &w)?, &link_key(id), observer.clone())
}

/// Takes observer `id` off the wrappers of its targets (`disconnect`).
fn unlink(ctx: &Ctx, s: &Shared, id: u32, nodes: &[NodeHandle]) {
    for &n in nodes {
        let Some(w) = node::known(ctx, s, n) else {
            continue;
        };
        let data = w.borrow().data.clone();
        if let Some(d) = data {
            let _ = d.remove(link_key(id));
        }
    }
}

/// Roots observer `id` while records wait for it: finds its object on one of its targets.
/// False when no target's wrapper holds it (nothing can have changed there, so nothing to
/// deliver to).
fn root<'js>(ctx: &Ctx<'js>, s: &Shared, id: u32) -> bool {
    let nodes: Vec<NodeHandle> = {
        let m = s.mutations.borrow();
        let Some(o) = m.list.iter().find(|o| o.id == id) else {
            return false;
        };
        if o.this.is_some() {
            return true;
        }
        o.regs.iter().map(|r| r.node).collect()
    };
    for n in nodes {
        let Some(w) = node::known(ctx, s, n) else {
            continue;
        };
        let data = w.borrow().data.clone();
        let Some(d) = data else { continue };
        let Ok(v) = table::prop(&d, &link_key(id)) else {
            continue;
        };
        if v.is_object() {
            let saved = Persistent::save(ctx, v);
            let mut m = s.mutations.borrow_mut();
            if let Some(o) = m.list.iter_mut().find(|o| o.id == id) {
                o.this = Some(saved);
                return true;
            }
            return false;
        }
    }
    false
}

impl Observer {
    /// Lets go of the root once nothing is queued; the caller drops the result outside any
    /// borrow of the state.
    fn unroot(&mut self) -> Option<Persistent<Value<'static>>> {
        self.queue.is_empty().then(|| self.this.take()).flatten()
    }
}

/// Logs, once until a registration goes, that `observe` refused a registration.
fn full(s: &Shared) {
    let first = !std::mem::replace(&mut s.mutations.borrow_mut().full, true);
    if first {
        s.log(
            LogLevel::Warn,
            format!("js: MutationObserver.observe: over {MAX_REGISTRATIONS} registrations or the budget; not observed"),
        );
    }
}

/// Drops the registrations of nodes the core no longer has (the sweep freed them: a removed
/// target nothing references). An observer left with no registration and no queued record
/// goes too. Called by [`node::sweep`].
pub(crate) fn forget_dead(s: &Shared, d: &mut dyn Dom) {
    let Ok(mut m) = s.mutations.try_borrow_mut() else {
        return;
    };
    if !m.on {
        return;
    }
    let (mut count, mut freed) = (0, 0);
    for o in &mut m.list {
        o.regs.retain(|r| {
            let live = d.exists(r.node);
            if !live {
                count += 1;
                freed += REG_BYTES + r.opts.bytes();
            }
            live
        });
    }
    if count == 0 {
        return;
    }
    let mut gone = Vec::new();
    let mut k = 0;
    while k < m.list.len() {
        if m.list[k].regs.is_empty() && m.list[k].queue.is_empty() {
            let o = m.list.remove(k);
            freed += OBSERVER_BYTES + o.bytes;
            gone.push(o);
        } else {
            k += 1;
        }
    }
    m.regs -= count;
    m.charged = m.charged.saturating_sub(freed);
    s.meter.sub(freed);
    m.full = false;
    if m.regs == 0 {
        m.on = false;
        ACTIVE.with(|a| a.set(a.get().saturating_sub(1)));
        d.record_mutations(false);
    }
    drop(m);
    drop(gone);
}

/// Turns the core's recording on with the first registration and off with the last.
fn recording(ctx: &Ctx, s: &Rc<Shared>) -> Result<()> {
    let want = s.mutations.borrow().regs > 0;
    if s.mutations.borrow().on == want {
        return Ok(());
    }
    bind::cx(ctx, s, |cx| cx.dom.record_mutations(want))?;
    s.mutations.borrow_mut().on = want;
    ACTIVE.with(|a| {
        a.set(if want {
            a.get() + 1
        } else {
            a.get().saturating_sub(1)
        })
    });
    Ok(())
}

/// `disconnect()`: no registrations, no queued records.
fn disconnect<'js>(ctx: &Ctx<'js>, this: &Value<'js>, _args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let id = id_of(ctx, this)?;
    let (gone, nodes) = {
        let mut m = s.mutations.borrow_mut();
        let Some(at) = m.list.iter().position(|o| o.id == id) else {
            return undefined(ctx);
        };
        let o = m.list.remove(at);
        let nodes: Vec<NodeHandle> = o.regs.iter().map(|r| r.node).collect();
        let freed = OBSERVER_BYTES
            + o.bytes
            + o.regs
                .iter()
                .map(|r| REG_BYTES + r.opts.bytes())
                .sum::<usize>();
        m.regs -= o.regs.len();
        m.charged = m.charged.saturating_sub(freed);
        s.meter.sub(freed);
        m.full = false;
        (o, nodes)
    };
    drop(gone);
    unlink(ctx, &s, id, &nodes);
    recording(ctx, &s)?;
    undefined(ctx)
}

/// `takeRecords()`: what is queued, now.
fn take_records<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let id = id_of(ctx, this)?;
    drain(ctx, &s)?;
    let taken = {
        let mut m = s.mutations.borrow_mut();
        let Some(o) = m.list.iter_mut().find(|o| o.id == id) else {
            return Ok(Array::new(ctx.clone())?.into_value());
        };
        let q = std::mem::take(&mut o.queue);
        let freed = std::mem::take(&mut o.bytes);
        o.nodes = 0;
        o.warned = false;
        let unrooted = o.unroot();
        m.charged = m.charged.saturating_sub(freed);
        s.meter.sub(freed);
        (q, unrooted)
    };
    records_array(ctx, taken.0)
}

fn records_array<'js>(ctx: &Ctx<'js>, queue: VecDeque<Queued>) -> Result<Value<'js>> {
    let a = Array::new(ctx.clone())?;
    for (i, q) in queue.into_iter().enumerate() {
        table::put_item(&a, i, q.record.restore(ctx)?.into_value())?;
    }
    Ok(a.into_value())
}

// ---- recording ----

#[cfg_attr(
    not(all(feature = "js-shadow-shim", not(feature = "js-shadow-dom"))),
    allow(dead_code)
)]
/// Runs `f` without recording: the host's own writes are not the page's changes. A no-op
/// wrapper without observers.
pub(crate) fn quiet<R>(ctx: &Ctx, s: &Rc<Shared>, f: impl FnOnce() -> Result<R>) -> Result<R> {
    if !s.mutations.borrow().on {
        return f();
    }
    let was = bind::cx(ctx, s, |cx| cx.dom.record_mutations(false))?;
    let r = f();
    let _ = bind::cx(ctx, s, |cx| cx.dom.record_mutations(was));
    r
}

/// [`quiet`] over the facade, for a write inside a facade closure.
pub(crate) fn unrecorded<R>(d: &mut dyn Dom, f: impl FnOnce(&mut dyn Dom) -> R) -> R {
    let was = d.record_mutations(false);
    let r = f(d);
    d.record_mutations(was);
    r
}

/// After a bound call (`wc::reactions`): the records it made are matched and queued. A call's
/// pending exception is kept across it.
#[inline(always)]
pub(crate) fn checkpoint<'js>(ctx: &Ctx<'js>, r: Result<Value<'js>>) -> Result<Value<'js>> {
    if ACTIVE.with(Cell::get) == 0 {
        return r;
    }
    checkpoint_slow(ctx, r)
}

#[inline(never)]
fn checkpoint_slow<'js>(ctx: &Ctx<'js>, r: Result<Value<'js>>) -> Result<Value<'js>> {
    let Ok(s) = shared(ctx) else { return r };
    if !s.mutations.borrow().on {
        return r;
    }
    let pending = match &r {
        Err(Error::Exception) => Some(ctx.catch()),
        _ => None,
    };
    // A failed drain (out of time or memory) is not the call's error: its DOM change already
    // happened. The records are lost (counted, logged); an interrupt surfaces at the page's
    // next JS operation, since the deadline has passed.
    if let Err(e) = drain(ctx, &s) {
        if matches!(e, Error::Exception) {
            let _ = ctx.catch();
        }
        drain_failed(&s);
    }
    match pending {
        Some(e) => Err(ctx.throw(e)),
        None => r,
    }
}

/// [`checkpoint`] for the end of an entry's own code (changes made outside a bound call).
pub(crate) fn settle(ctx: &Ctx, s: &Rc<Shared>) {
    if ACTIVE.with(Cell::get) > 0 && drain(ctx, s).is_err() {
        super::report(ctx, s);
        drain_failed(s);
    }
}

/// A failed [`drain`]: the records it had taken from the core are lost.
fn drain_failed(s: &Shared) {
    let taken = std::mem::take(&mut s.mutations.borrow_mut().taken);
    lost(s, taken);
}

/// `count` records that could not be made or delivered (out of memory): counted, and logged once.
fn lost(s: &Shared, count: u64) {
    let first = {
        let mut m = s.mutations.borrow_mut();
        m.dropped += count;
        !std::mem::replace(&mut m.flooded, true)
    };
    if first {
        s.log(
            LogLevel::Warn,
            "js: MutationObserver: records lost (out of memory or time)".to_owned(),
        );
    }
}

/// Takes the core's records, matches them to the registrations, queues the records objects
/// and schedules the delivery. The caps apply while the records are made: per observer only
/// the newest that fit are built, and the entry's time and the meter are checked as it goes.
pub(crate) fn drain(ctx: &Ctx, s: &Rc<Shared>) -> Result<()> {
    if !s.mutations.borrow().on {
        return Ok(());
    }
    #[cfg(test)]
    if FAIL_DRAIN.with(|f| f.replace(false)) {
        return Err(Error::Allocation);
    }
    let batch = bind::cx(ctx, s, |cx| cx.dom.take_mutations())?;
    s.mutations.borrow_mut().taken = batch.records.len() as u64;
    if batch.dropped > 0 {
        let first = {
            let mut m = s.mutations.borrow_mut();
            m.dropped += batch.dropped as u64;
            !std::mem::replace(&mut m.flooded, true)
        };
        if first {
            s.log(
                LogLevel::Warn,
                "js: MutationObserver: too many changes before they could be reported; some dropped"
                    .to_owned(),
            );
        }
    }
    if batch.records.is_empty() {
        return Ok(());
    }
    // Which records each observer wants (and with their old values), found without JS running.
    let wanted: Vec<Vec<(u32, bool)>> = bind::cx(ctx, s, |cx| {
        let m = s.mutations.borrow();
        batch
            .records
            .iter()
            .map(|r| matching(&m, &*cx.dom, r))
            .collect()
    })?;
    let sizes: Vec<usize> = batch
        .records
        .iter()
        .map(|r| match r {
            Mutation::ChildList { added, removed, .. } => added.len() + removed.len(),
            _ => 0,
        })
        .collect();
    let mut per: Vec<(u32, Vec<(usize, bool)>)> = Vec::new();
    for (i, who) in wanted.into_iter().enumerate() {
        for (id, old) in who {
            match per.iter_mut().find(|(o, _)| *o == id) {
                Some((_, v)) => v.push((i, old)),
                None => per.push((id, vec![(i, old)])),
            }
        }
    }
    let empty = Array::new(ctx.clone())?;
    let queued_for: Vec<u32> = per.iter().map(|(id, _)| *id).collect();
    let mut parts: Vec<Option<Option<Parts>>> = (0..batch.records.len()).map(|_| None).collect();
    let (mut overflow, mut woke) = (false, false);
    let build = || -> Result<()> {
        for (id, mut mine) in per {
            // Records wait for delivery: the observer is rooted until then.
            if !root(ctx, s, id) {
                continue;
            }
            // Of this batch an observer queues at most the newest records within the caps;
            // the rest would be dropped at once, so they are not made.
            let (mut n, mut nodes) = (0, 0);
            let keep = mine
                .iter()
                .rev()
                .take_while(|(i, _)| {
                    n += 1;
                    nodes += sizes[*i];
                    n <= MAX_RECORDS && nodes <= MAX_RECORD_NODES
                })
                .count();
            if keep < mine.len() {
                let skipped = mine.len() - keep;
                mine.drain(..skipped);
                let mut m = s.mutations.borrow_mut();
                m.dropped += skipped as u64;
                if let Some(o) = m.list.iter_mut().find(|o| o.id == id) {
                    overflow |= !std::mem::replace(&mut o.warned, true);
                }
            }
            for (i, old) in mine {
                if s.past_deadline() {
                    return Err(Exception::throw_internal(
                        ctx,
                        "MutationObserver: out of time",
                    ));
                }
                let record = &batch.records[i];
                if parts[i].is_none() {
                    parts[i] = Some(Parts::of(ctx, s, record, &empty)?);
                }
                let Some(Some(p)) = &parts[i] else { continue };
                let bytes = record_bytes(p.nodes);
                if !s.meter.fits(bytes) {
                    return Err(Error::Allocation);
                }
                let o = p.record(ctx, s, record, old)?;
                let queued = Queued {
                    record: Persistent::save(ctx, o),
                    nodes: p.nodes,
                    bytes,
                };
                woke |= push(s, id, queued, &mut overflow);
            }
        }
        Ok(())
    };
    let result = build();
    drop(parts);
    // An observer none of whose records was made (failed or skipped) is not left rooted.
    let loose: Vec<_> = {
        let mut m = s.mutations.borrow_mut();
        m.list
            .iter_mut()
            .filter(|o| queued_for.contains(&o.id))
            .filter_map(Observer::unroot)
            .collect()
    };
    drop(loose);
    if overflow {
        s.log(
            LogLevel::Warn,
            format!("js: MutationObserver: over {MAX_RECORDS} records or {MAX_RECORD_NODES} nodes queued; the oldest dropped"),
        );
    }
    if woke
        && !std::mem::replace(&mut s.mutations.borrow_mut().scheduled, true)
        && let Err(e) = schedule_delivery(ctx, s)
    {
        s.mutations.borrow_mut().scheduled = false;
        return Err(e);
    }
    result
}

/// Appends a made record to its observer's queue, dropping the oldest past the caps. Whether
/// the observer exists.
fn push(s: &Shared, id: u32, q: Queued, overflow: &mut bool) -> bool {
    let bytes = q.bytes;
    let mut over = Vec::new();
    let found = {
        let mut m = s.mutations.borrow_mut();
        let Some(o) = m.list.iter_mut().find(|o| o.id == id) else {
            return false;
        };
        o.nodes += q.nodes;
        o.bytes += bytes;
        o.queue.push_back(q);
        let mut freed = 0;
        let mut dropped = 0;
        while o.queue.len() > MAX_RECORDS || o.nodes > MAX_RECORD_NODES {
            let Some(old) = o.queue.pop_front() else {
                break;
            };
            o.nodes -= old.nodes;
            let b = old.bytes;
            o.bytes -= b;
            freed += b;
            dropped += 1;
            *overflow |= !std::mem::replace(&mut o.warned, true);
            over.push(old);
        }
        m.dropped += dropped;
        m.charged = (m.charged + bytes).saturating_sub(freed);
        s.meter.add(bytes);
        s.meter.sub(freed);
        true
    };
    drop(over);
    found
}

/// The observers that want `record`, by id, and whether any registration of each asked for the
/// old value.
fn matching(m: &Mutations, d: &dyn Dom, record: &Mutation) -> Vec<(u32, bool)> {
    if m.regs == 0 {
        return Vec::new();
    }
    let target = match record {
        Mutation::ChildList { target, .. }
        | Mutation::Attributes { target, .. }
        | Mutation::CharacterData { target, .. } => *target,
    };
    // The target and its ancestors, up to the root of its tree: a shadow root ends it (the
    // shim's container is the root of its tree).
    let mut chain = vec![target];
    while let Some(p) = d.parent(*chain.last().unwrap_or(&target)) {
        #[cfg(all(feature = "js-shadow-shim", not(feature = "js-shadow-dom")))]
        if d.tag(*chain.last().unwrap_or(&target)).as_deref() == Some(super::scope::ROOT_TAG) {
            break;
        }
        chain.push(p);
    }
    let mut out = Vec::new();
    for o in &m.list {
        let mut hit: Option<bool> = None;
        for r in &o.regs {
            let Some(old) = r.opts.wants(record) else {
                continue;
            };
            let near = match chain.iter().position(|&n| n == r.node) {
                Some(0) => true,
                Some(_) => r.opts.subtree,
                None => false,
            };
            if near {
                hit = Some(hit.unwrap_or(false) || old);
            }
        }
        if let Some(old) = hit {
            out.push((o.id, old));
        }
    }
    out
}

/// What the observers' objects for one record share.
struct Parts<'js> {
    target: Value<'js>,
    added: Value<'js>,
    removed: Value<'js>,
    previous: Value<'js>,
    next: Value<'js>,
    nodes: usize,
}

impl<'js> Parts<'js> {
    /// `None` when the record's target is gone.
    fn of(
        ctx: &Ctx<'js>,
        s: &Rc<Shared>,
        record: &Mutation,
        empty: &Array<'js>,
    ) -> Result<Option<Self>> {
        let (target, added, removed, prev, next) = match record {
            Mutation::ChildList {
                target,
                added,
                removed,
                previous_sibling,
                next_sibling,
            } => (
                *target,
                added.clone(),
                removed.clone(),
                *previous_sibling,
                *next_sibling,
            ),
            Mutation::Attributes { target, .. } | Mutation::CharacterData { target, .. } => {
                (*target, Vec::new(), Vec::new(), None, None)
            }
        };
        let target = bind::wrap(ctx, s, Some(target))?;
        if target.is_null() {
            return Ok(None);
        }
        let nodes = added.len() + removed.len();
        let list = |v: Vec<NodeHandle>| match v.is_empty() {
            true => Ok::<_, Error>(empty.clone().into_value()),
            false => bind::wrap_list(ctx, v),
        };
        Ok(Some(Self {
            target,
            added: list(added)?,
            removed: list(removed)?,
            previous: bind::wrap(ctx, s, prev)?,
            next: bind::wrap(ctx, s, next)?,
            nodes,
        }))
    }

    /// One observer's `MutationRecord`.
    fn record(&self, ctx: &Ctx<'js>, s: &Shared, m: &Mutation, old: bool) -> Result<Object<'js>> {
        let null = || Value::new_null(ctx.clone());
        let text = |t: &str| table::string(ctx, t);
        let (kind, name, old_value) = match m {
            Mutation::ChildList { .. } => ("childList", None, None),
            Mutation::Attributes {
                name, old_value, ..
            } => ("attributes", Some(name.as_str()), old_value.as_deref()),
            Mutation::CharacterData { old_value, .. } => {
                ("characterData", None, Some(old_value.as_str()))
            }
        };
        let o = Object::new(ctx.clone())?;
        o.set_prototype(Some(&node::proto(ctx, s, If::MutationRecord)?))?;
        table::put(&o, "type", text(kind)?)?;
        table::put(&o, "target", self.target.clone())?;
        table::put(&o, "addedNodes", self.added.clone())?;
        table::put(&o, "removedNodes", self.removed.clone())?;
        table::put(&o, "previousSibling", self.previous.clone())?;
        table::put(&o, "nextSibling", self.next.clone())?;
        table::put(&o, "attributeName", name.map_or_else(|| Ok(null()), text)?)?;
        table::put(&o, "attributeNamespace", null())?;
        let old_value = match (old, old_value) {
            (true, Some(v)) => text(v)?,
            _ => null(),
        };
        table::put(&o, "oldValue", old_value)?;
        Ok(o)
    }
}

// ---- delivery ----

/// Queues the microtask that delivers (the page's own `queueMicrotask` may be replaced).
fn schedule_delivery(ctx: &Ctx, s: &Rc<Shared>) -> Result<()> {
    let queue = bind::kept(ctx, s, Keep::QueueMicrotask)?
        .ok_or_else(|| Exception::throw_internal(ctx, "no queueMicrotask"))?;
    let job = Function::new(ctx.clone(), |ctx: Ctx| -> Result<()> { deliver(&ctx) })?;
    table::call_fn(ctx, &queue, &undefined(ctx)?, &[job.into_value()])?;
    Ok(())
}

/// The microtask: each observer with records, in creation order, gets one callback. Each
/// takes its queue at its own turn: an observer an earlier callback disconnected gets
/// nothing, and the records an earlier callback made are in a later observer's batch.
fn deliver(ctx: &Ctx) -> Result<()> {
    let s = shared(ctx)?;
    let ids: Vec<u32> = {
        let mut m = s.mutations.borrow_mut();
        m.scheduled = false;
        m.list.iter().map(|o| o.id).collect()
    };
    for id in ids {
        let taken = {
            let mut m = s.mutations.borrow_mut();
            let Some(o) = m.list.iter_mut().find(|o| o.id == id) else {
                continue;
            };
            if o.queue.is_empty() {
                continue;
            }
            let q = std::mem::take(&mut o.queue);
            let freed = std::mem::take(&mut o.bytes);
            o.nodes = 0;
            o.warned = false;
            // The queue is taken: the object is held by this call from here (and, if the
            // callback makes records, rooted again by [`root`]).
            let this = o.unroot();
            m.charged = m.charged.saturating_sub(freed);
            s.meter.sub(freed);
            (this, q)
        };
        let (this, queue) = taken;
        let Some(this) = this else {
            continue;
        };
        let count = queue.len() as u64;
        // The queue is taken: a failure here loses its records, but not the other observers'.
        let made = (|| -> Result<Option<(Value, Function, Value)>> {
            #[cfg(test)]
            if FAIL_DELIVER.with(|f| f.replace(false)) {
                return Err(Error::Allocation);
            }
            let this = this.restore(ctx)?;
            let Ok(w) = Wrapper::from_value(&this) else {
                return Ok(None);
            };
            let Some(f) = table::prop(&events::data(ctx, &w)?, "c")?.into_function() else {
                return Ok(None);
            };
            Ok(Some((this, f, records_array(ctx, queue)?)))
        })();
        let (this, f, records) = match made {
            Ok(Some(call)) => call,
            Ok(None) => continue,
            Err(e) => {
                if matches!(e, Error::Exception) {
                    let _ = ctx.catch();
                }
                lost(&s, count);
                retire(&s, id);
                if s.out_of_memory.get() || s.past_deadline() {
                    abandon(&s);
                    return Ok(());
                }
                continue;
            }
        };
        s.mutations.borrow_mut().delivered += count;
        let r: Result<Value> = f.call((This(this.clone()), records, this));
        retire(&s, id);
        if r.is_err() {
            super::report(ctx, &s);
            // Past the entry's time every further callback would be interrupted at once, and
            // the records they make would only come back: end it.
            if s.out_of_memory.get() || s.past_deadline() {
                abandon(&s);
                return Ok(());
            }
        }
    }
    Ok(())
}

/// Removes observer `id` if it has no registration and nothing queued: nothing can reach it
/// any more.
fn retire(s: &Shared, id: u32) {
    let gone = {
        let mut m = s.mutations.borrow_mut();
        let Some(at) = m
            .list
            .iter()
            .position(|o| o.id == id && o.regs.is_empty() && o.queue.is_empty())
        else {
            return;
        };
        let o = m.list.remove(at);
        let freed = OBSERVER_BYTES + o.bytes;
        m.charged = m.charged.saturating_sub(freed);
        s.meter.sub(freed);
        o
    };
    drop(gone);
}

/// Drops every queued record (the page ran out of time or memory).
fn abandon(s: &Shared) {
    let gone: (Vec<_>, Vec<_>) = {
        let mut m = s.mutations.borrow_mut();
        let (mut gone, mut roots) = (Vec::new(), Vec::new());
        let (mut count, mut freed) = (0, 0);
        for o in &mut m.list {
            o.nodes = 0;
            freed += std::mem::take(&mut o.bytes);
            count += o.queue.len();
            gone.push(std::mem::take(&mut o.queue));
            // Nothing is queued any more: the object is no longer rooted.
            roots.push(o.this.take());
        }
        m.dropped += count as u64;
        m.charged = m.charged.saturating_sub(freed);
        s.meter.sub(freed);
        (gone, roots)
    };
    drop(gone);
}

// ---- state ----

impl Drop for Mutations {
    /// A page dropped without a reset must not leave recording on for the next one.
    fn drop(&mut self) {
        if self.on {
            ACTIVE.with(|a| a.set(a.get().saturating_sub(1)));
        }
    }
}

impl Mutations {
    /// Drops every registration and record (the page's reset).
    pub(crate) fn clear(&mut self, meter: &JsMeter) {
        let list = std::mem::take(&mut self.list);
        if self.on {
            ACTIVE.with(|a| a.set(a.get().saturating_sub(1)));
        }
        self.on = false;
        self.scheduled = false;
        self.regs = 0;
        meter.sub(std::mem::take(&mut self.charged));
        drop(list);
    }

    /// Whether the core records (some registration exists).
    pub(crate) fn is_on(&self) -> bool {
        self.on
    }

    /// What the page's observers hold, for the stats line.
    pub(crate) fn summary(&self) -> String {
        format!(
            "mutation observers {}, registrations {}, records delivered {}, records dropped {}",
            self.list.len(),
            self.regs,
            self.delivered,
            self.dropped
        )
    }

    /// What is charged to the meter (tests).
    #[cfg(test)]
    pub(crate) fn charged(&self) -> usize {
        self.charged
    }
}

/// Pages on this thread with recording on (tests).
#[cfg(test)]
pub(crate) fn active() -> u32 {
    ACTIVE.with(Cell::get)
}

#[cfg(test)]
thread_local! {
    static FAIL_DRAIN: Cell<bool> = const { Cell::new(false) };
    static FAIL_DELIVER: Cell<bool> = const { Cell::new(false) };
}

/// Makes the next observer's delivery fail as if out of memory (tests).
#[cfg(test)]
pub(crate) fn fail_next_delivery() {
    FAIL_DELIVER.with(|f| f.set(true));
}

/// Makes the next drain fail as if out of memory (tests).
#[cfg(test)]
pub(crate) fn fail_next_drain() {
    FAIL_DRAIN.with(|f| f.set(true));
}
