//! `IntersectionObserver` and `ResizeObserver` (docs/js/web-apis.md), driven by the last
//! layout: once per tick, outside JS, each observed element's border box is compared with
//! what its observer last reported; only a change enters JS, with one callback per observer.
//!
//! An intersection is the border box against the viewport (or the root element's border box),
//! grown by `rootMargin`; ancestors' clipping is not modelled. A resize compares and reports
//! the content box (`borderBoxSize` is the border box).
//!
//! Checks come at most once per [`FRAME_MS`] of the engine clock, as a browser's rendering
//! steps do, so callbacks that keep changing what they observe cannot spin the CPU. A record
//! counts as reported before its entry is made, so a failure there does not repeat it.
//!
//! The page keeps at most [`MAX_TARGETS`] observations and [`MAX_THRESHOLDS`] thresholds per
//! observer; each is charged to the JS meter. No host state stays borrowed while JS runs:
//! entries are made after the records are taken, and with defined (not assigned) properties.

use std::rc::Rc;

use embedded_browser::{Dom, DomRect, JsMeter, NodeHandle};
use rquickjs::convert::Coerced;
use rquickjs::function::This;
use rquickjs::{Array, Class, Ctx, Exception, FromJs, Object, Persistent, Value};

type Result<T, E = rquickjs::Error> = std::result::Result<T, E>;

use super::Shared;
use super::bind::{self, If, On, shared, undefined};
use super::events;
use super::node::{self, NodeObj, Wrapper};
use super::stubs::log_once;
use super::table::{self, Argv, Member, Read, to_string};

/// Observations the page keeps, over all observers.
pub(crate) const MAX_TARGETS: usize = 512;
/// Thresholds an intersection observer keeps (101, `0, 0.01, ... 1`, is a common list); a
/// longer list is thinned evenly.
pub(crate) const MAX_THRESHOLDS: usize = 128;
/// The least time between two checks, in ms of the engine clock: a frame.
pub(crate) const FRAME_MS: u64 = 16;
/// What one observation costs outside the JS heap: its entry and the list's growth room.
const TARGET_BYTES: usize = 2 * std::mem::size_of::<Target>();
/// What one observer costs outside the JS heap.
const OBSERVER_BYTES: usize = 2 * std::mem::size_of::<Observer>();

/// The page's observers.
#[derive(Default)]
pub(crate) struct Observers {
    list: Vec<Observer>,
    next_id: u32,
    /// An observation not reported yet: look at the next tick.
    fresh: bool,
    /// What [`changed`] found, for [`deliver`].
    records: Vec<Record>,
    /// [`Shared::entries`] at the last [`recheck`].
    seen: u32,
    /// Whether the cap was logged (until observations go again).
    full: bool,
    /// The engine clock at the last check.
    checked_at: Option<u64>,
}

/// An observer with observations; one without is only its JS object, which the page may drop.
struct Observer {
    id: u32,
    this: Persistent<Value<'static>>,
    kind: Kind,
    targets: Vec<Target>,
}

enum Kind {
    Intersection {
        root: Option<NodeHandle>,
        /// Top, right, bottom, left: px, or a fraction of the root's size.
        margin: [Len; 4],
        thresholds: Vec<f32>,
    },
    Resize,
}

#[derive(Clone, Copy, PartialEq)]
enum Len {
    Px(f32),
    Part(f32),
}

impl Len {
    fn of(self, size: f32) -> f32 {
        match self {
            Len::Px(v) => v,
            Len::Part(p) => p * size,
        }
    }
}

struct Target {
    node: NodeHandle,
    /// Its wrapper, so `entry.target` is the element the page observed.
    wrapper: Persistent<Value<'static>>,
    /// Intersection: the threshold index and whether it intersected (`None`: not reported).
    /// Resize: the size reported last (`(0, 0)` at first, as the spec has it).
    last: Last,
}

#[derive(Clone, Copy, PartialEq)]
enum Last {
    Crossed(Option<(usize, bool)>),
    Size(f32, f32),
}

/// One record found outside JS.
#[derive(Clone, Copy)]
struct Record {
    observer: u32,
    target: usize,
    border: DomRect,
    /// Resize: the content box, its `x` and `y` the padding's widths (as `contentRect`).
    content: DomRect,
    /// Intersection: the root's rect, the intersection, the ratio, whether it intersects and
    /// the threshold index.
    hit: Option<(DomRect, DomRect, f32, bool, usize)>,
}

pub(crate) const MEMBERS: &[Member] = &[
    Member::call(On::IntersectionObs, c"observe", 1, observe),
    Member::call(On::IntersectionObs, c"unobserve", 1, unobserve),
    Member::call(On::IntersectionObs, c"disconnect", 0, disconnect),
    Member::call(On::IntersectionObs, c"takeRecords", 0, take_records),
    Member::get(On::IntersectionObs, c"root", Read::Js(root)),
    Member::get(On::IntersectionObs, c"rootMargin", Read::Js(root_margin)),
    Member::get(On::IntersectionObs, c"thresholds", Read::Js(thresholds)),
    Member::call(On::ResizeObs, c"observe", 1, observe),
    Member::call(On::ResizeObs, c"unobserve", 1, unobserve),
    Member::call(On::ResizeObs, c"disconnect", 0, disconnect),
    // An inert `MutationObserver`: it never reports, but its records are a real empty list.
    Member::call(On::MutationObs, c"observe", 1, inert),
    Member::call(On::MutationObs, c"disconnect", 0, inert),
    Member::call(On::MutationObs, c"takeRecords", 0, no_records),
    // Feature tests read these on the entry prototypes; an entry's own values shadow them.
    Member::konst(On::IntersectionEntry, c"intersectionRatio", 0),
    Member::konst(On::IntersectionEntry, c"isIntersecting", 0),
];

// ---- constructors ----

/// `new IntersectionObserver(callback, {root, rootMargin, threshold})`.
pub(crate) fn new_intersection<'js>(
    ctx: &Ctx<'js>,
    target: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let opts = args.get(1).into_object();
    let opt = |k: &str| match &opts {
        Some(o) => table::prop(o, k),
        None => undefined(ctx),
    };
    let root = match opt("root")? {
        v if v.is_undefined() || v.is_null() => Value::new_null(ctx.clone()),
        v if node_of(&v).is_some() => v,
        _ => return Err(Exception::throw_type(ctx, "root is not an Element")),
    };
    let margin = match opt("rootMargin")? {
        v if v.is_undefined() => [Len::Px(0.0); 4],
        v => parse_margin(&table::to_string(v)?)
            .ok_or_else(|| Exception::throw_syntax(ctx, "rootMargin: not px or %"))?,
    };
    let mut list = Vec::new();
    match opt("threshold")? {
        v if v.is_undefined() => {}
        v => match v.as_array() {
            Some(a) => {
                for i in 0..a.len() {
                    list.push(number(ctx, a.get(i)?)?);
                }
            }
            None => list.push(number(ctx, v)?),
        },
    }
    if list.iter().any(|t| !(0.0..=1.0).contains(t)) {
        return Err(Exception::throw_range(ctx, "threshold outside [0, 1]"));
    }
    if list.is_empty() {
        list.push(0.0);
    }
    list.sort_by(f64::total_cmp);
    list.dedup();
    if list.len() > MAX_THRESHOLDS {
        let n = list.len() - 1;
        list = (0..MAX_THRESHOLDS)
            .map(|i| list[i * n / (MAX_THRESHOLDS - 1)])
            .collect();
    }
    let thresholds = Array::new(ctx.clone())?;
    for (i, t) in list.into_iter().enumerate() {
        table::put_item(&thresholds, i, Value::new_float(ctx.clone(), t))?;
    }
    let o = construct(ctx, target, args, If::IntersectionObserver)?;
    let data = events::data(ctx, &o)?;
    table::put(&data, "r", root)?;
    table::put(&data, "m", table::string(ctx, &margin_text(&margin))?)?;
    table::put(&data, "t", thresholds.into_value())?;
    Ok(o.into_value())
}

/// `new ResizeObserver(callback)`.
pub(crate) fn new_resize<'js>(
    ctx: &Ctx<'js>,
    target: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    Ok(construct(ctx, target, args, If::ResizeObserver)?.into_value())
}

/// A threshold, as WebIDL's `double` converts it (`'0.5'` is 0.5); NaN fails the range check.
fn number<'js>(ctx: &Ctx<'js>, v: Value<'js>) -> Result<f64> {
    Ok(Coerced::<f64>::from_js(ctx, v)?.0)
}

fn node_of(v: &Value) -> Option<NodeHandle> {
    Wrapper::from_value(v).ok().and_then(|w| w.borrow().node)
}

/// The observer object: a wrapper without a node whose data holds its id (`i`), callback
/// (`c`) and, for intersections, its root (`r`), margin (`m`) and thresholds (`t`). The Rust
/// side holds it only while it observes something, so a page can drop an idle one.
fn construct<'js>(
    ctx: &Ctx<'js>,
    target: &Value<'js>,
    args: &Argv<'_, 'js>,
    i: If,
) -> Result<Wrapper<'js>> {
    let s = shared(ctx)?;
    let Some(f) = args.function(0)? else {
        return Err(Exception::throw_type(ctx, "callback is not a function"));
    };
    let proto = match target.as_object().map(|t| table::prop(t, "prototype")) {
        Some(Ok(p)) if p.is_object() => p.into_object(),
        _ => None,
    };
    let proto = match proto {
        Some(p) => p,
        None => node::proto(ctx, &s, i)?,
    };
    let o = Class::instance_proto(NodeObj::window(), proto)?;
    let data = events::data(ctx, &o)?;
    let id = {
        let mut obs = s.observers.borrow_mut();
        obs.next_id = obs.next_id.wrapping_add(1);
        obs.next_id
    };
    table::put(&data, "i", Value::new_number(ctx.clone(), f64::from(id)))?;
    table::put(&data, "c", f.into_value())?;
    Ok(o)
}

/// `rootMargin`: one to four lengths in px or %, as CSS `margin`.
fn parse_margin(text: &str) -> Option<[Len; 4]> {
    let mut v = Vec::new();
    for word in text.split_ascii_whitespace() {
        let len = match word.strip_suffix('%') {
            Some(n) => Len::Part(n.parse::<f32>().ok()? / 100.0),
            None => Len::Px(word.strip_suffix("px").unwrap_or(word).parse().ok()?),
        };
        v.push(len);
    }
    match v[..] {
        [] => Some([Len::Px(0.0); 4]),
        [a] => Some([a; 4]),
        [a, b] => Some([a, b, a, b]),
        [a, b, c] => Some([a, b, c, b]),
        [a, b, c, d] => Some([a, b, c, d]),
        _ => None,
    }
}

/// The margin as `rootMargin` reads: four lengths.
fn margin_text(m: &[Len; 4]) -> String {
    let words: Vec<String> = m
        .iter()
        .map(|l| match l {
            Len::Px(v) => format!("{v}px"),
            Len::Part(p) => format!("{}%", p * 100.0),
        })
        .collect();
    words.join(" ")
}

/// `new MutationObserver(callback)`: logged once as a stub; nothing is recorded.
pub(crate) fn new_mutation<'js>(
    ctx: &Ctx<'js>,
    target: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    log_once(&s, "MutationObserver");
    let proto = match target.as_object().map(|t| table::prop(t, "prototype")) {
        Some(Ok(p)) if p.is_object() => p.into_object(),
        _ => None,
    };
    let o = Object::new(ctx.clone())?;
    match proto {
        Some(p) => o.set_prototype(Some(&p))?,
        None => o.set_prototype(Some(&node::proto(ctx, &s, If::MutationObserver)?))?,
    }
    let _ = args;
    Ok(o.into_value())
}

fn inert<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, _args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    undefined(ctx)
}

fn no_records<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    Ok(Array::new(ctx.clone())?.into_value())
}

// ---- methods ----

/// The observer's data and id, from `this`.
fn data_of<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<(Object<'js>, u32)> {
    let not = || Exception::throw_type(ctx, "not an observer");
    let w = Wrapper::from_value(this).map_err(|_| not())?;
    let data = events::data(ctx, &w)?;
    match table::prop(&data, "i")?.as_number() {
        Some(i) => Ok((data, i as u32)),
        None => Err(not()),
    }
}

/// The observer's settings, from its data.
fn kind_of<'js>(ctx: &Ctx<'js>, data: &Object<'js>) -> Result<Kind> {
    let t = table::prop(data, "t")?;
    let Some(t) = t.as_array() else {
        return Ok(Kind::Resize);
    };
    let mut thresholds = Vec::with_capacity(t.len());
    for i in 0..t.len() {
        thresholds.push(number(ctx, t.get(i)?)? as f32);
    }
    let margin = to_string(table::prop(data, "m")?)?;
    Ok(Kind::Intersection {
        root: node_of(&table::prop(data, "r")?),
        margin: parse_margin(&margin).unwrap_or([Len::Px(0.0); 4]),
        thresholds,
    })
}

/// `observe(element)`: reported at the next tick, then on each change.
fn observe<'js>(ctx: &Ctx<'js>, this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let (data, id) = data_of(ctx, this)?;
    let el = args.get(0);
    let Some(node) = node_of(&el) else {
        return Err(Exception::throw_type(ctx, "not an Element"));
    };
    let kind = kind_of(ctx, &data)?;
    let bytes = TARGET_BYTES + kind_bytes(&kind);
    // At the cap or short of room: observations of elements out of the document go first.
    if s.observers.borrow().total() >= MAX_TARGETS || !s.meter.fits(bytes) {
        evict_detached(ctx, &s)?;
    }
    let mut obs = s.observers.borrow_mut();
    let total = obs.total();
    let at = obs.list.iter().position(|o| o.id == id);
    if at.is_some_and(|i| obs.list[i].targets.iter().any(|t| t.node == node)) {
        return undefined(ctx);
    }
    let bytes = TARGET_BYTES + if at.is_none() { kind_bytes(&kind) } else { 0 };
    if total >= MAX_TARGETS || !s.meter.fits(bytes) {
        if !std::mem::replace(&mut obs.full, true) {
            drop(obs);
            s.log(
                embedded_browser::LogLevel::Warn,
                format!("js: observe: over {MAX_TARGETS} observations or the budget; not observed"),
            );
        }
        return undefined(ctx);
    }
    let last = match kind {
        Kind::Intersection { .. } => Last::Crossed(None),
        Kind::Resize => Last::Size(0.0, 0.0),
    };
    let at = match at {
        Some(i) => i,
        None => {
            obs.list.push(Observer {
                id,
                this: Persistent::save(ctx, this.clone()),
                kind,
                targets: Vec::new(),
            });
            obs.list.len() - 1
        }
    };
    obs.list[at].targets.push(Target {
        node,
        wrapper: Persistent::save(ctx, el),
        last,
    });
    obs.fresh = true;
    s.meter.add(bytes);
    undefined(ctx)
}

/// What an observer's entry costs outside the JS heap, its thresholds included.
fn kind_bytes(k: &Kind) -> usize {
    OBSERVER_BYTES
        + match k {
            Kind::Intersection { thresholds, .. } => thresholds.capacity() * 4,
            Kind::Resize => 0,
        }
}

/// At the cap or short of room: the observations of elements out of the document go, as they
/// cannot change until put back.
fn evict_detached(ctx: &Ctx, s: &Shared) -> Result<()> {
    let nodes: Vec<NodeHandle> = s
        .observers
        .borrow()
        .list
        .iter()
        .flat_map(|o| o.targets.iter().map(|t| t.node))
        .collect();
    let detached: Vec<NodeHandle> = bind::cx(ctx, s, |cx| {
        let d = &*cx.dom;
        let doc = d.document();
        nodes
            .into_iter()
            .filter(|&n| node::tree_root(d, n) != doc)
            .collect()
    })?;
    s.observers
        .borrow_mut()
        .retain(&s.meter, |_, t| !detached.contains(&t.node));
    Ok(())
}

fn unobserve<'js>(ctx: &Ctx<'js>, this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let (_, id) = data_of(ctx, this)?;
    let node = node_of(&args.get(0));
    s.observers
        .borrow_mut()
        .retain(&s.meter, |o, t| o.id != id || Some(t.node) != node);
    undefined(ctx)
}

/// `disconnect()`: no more observations; `observe` starts again.
fn disconnect<'js>(ctx: &Ctx<'js>, this: &Value<'js>, _args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let (_, id) = data_of(ctx, this)?;
    s.observers.borrow_mut().retain(&s.meter, |o, _| o.id != id);
    undefined(ctx)
}

/// `takeRecords()`: records are found and delivered in the same tick, so none wait.
fn take_records<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    data_of(ctx, this)?;
    Ok(Array::new(ctx.clone())?.into_value())
}

fn root<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    table::prop(&data_of(ctx, this)?.0, "r")
}

fn root_margin<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    table::prop(&data_of(ctx, this)?.0, "m")
}

fn thresholds<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    table::prop(&data_of(ctx, this)?.0, "t")
}
// ---- the tick ----

/// When an observation waits for a look: at once, or a frame after the last check.
pub(crate) fn wake(s: &Shared, now: u64) -> Option<u64> {
    let obs = s.observers.borrow();
    obs.fresh.then(|| match obs.checked_at {
        // A clock that went back: a new frame at once.
        Some(t) if now >= t => (t + FRAME_MS).max(now),
        _ => now,
    })
}

/// At the end of a tick's tasks: if JS ran since the last one, the layout the core resolves
/// next may move observed boxes, so the next tick looks again (it would not come otherwise).
pub(crate) fn recheck(s: &Shared) {
    let entries = s.entries.get();
    let mut obs = s.observers.borrow_mut();
    if entries != obs.seen && !obs.list.is_empty() {
        obs.fresh = true;
    }
    obs.seen = entries;
}

/// Whether any observation changed since its last report, from the last layout; outside JS.
/// Observations of nodes that are gone end here.
pub(crate) fn changed(s: &Shared, d: &dyn Dom, now: u64) -> bool {
    let mut obs = s.observers.borrow_mut();
    if obs.list.is_empty() {
        obs.fresh = false;
        return false;
    }
    // A clock that went back (a new page, a test's clock) starts a new frame.
    if obs
        .checked_at
        .is_some_and(|t| now >= t && now < t + FRAME_MS)
    {
        // Not a frame yet: look then (`wake`).
        obs.fresh = true;
        return false;
    }
    obs.fresh = false;
    obs.checked_at = Some(now);
    obs.retain(&s.meter, |_, t| d.kind(t.node).is_some());
    let mut found = Vec::new();
    find(&obs, d, &mut found);
    obs.records = found;
    !obs.records.is_empty()
}

fn find(obs: &Observers, d: &dyn Dom, out: &mut Vec<Record>) {
    let view = d.viewport().unwrap_or_default();
    for o in &obs.list {
        for (i, t) in o.targets.iter().enumerate() {
            let border = d.border_box(t.node);
            match &o.kind {
                Kind::Resize => {
                    let b = border.unwrap_or_default();
                    let c = match border {
                        Some(_) => {
                            let c = d.content_box(t.node).unwrap_or(b);
                            let (x, y) = d.padding_offset(t.node).unwrap_or_default();
                            DomRect { x, y, ..c }
                        }
                        None => DomRect::default(),
                    };
                    if Last::Size(c.width, c.height) != t.last {
                        out.push(Record {
                            observer: o.id,
                            target: i,
                            border: b,
                            content: c,
                            hit: None,
                        });
                    }
                }
                Kind::Intersection {
                    root,
                    margin,
                    thresholds,
                } => {
                    // The document as root is the viewport, as no root is.
                    let base = match root {
                        Some(r) if d.kind(*r) != Some(embedded_browser::NodeKind::Document) => {
                            d.border_box(*r).unwrap_or_default()
                        }
                        _ => view,
                    };
                    let rb = grow(base, margin);
                    let (isect, ratio, hit) = match border {
                        Some(b) => intersect(b, rb),
                        None => (DomRect::default(), 0.0, false),
                    };
                    // The first threshold above the ratio (they are sorted).
                    let index = match hit {
                        true => thresholds.partition_point(|&x| x <= ratio),
                        false => 0,
                    };
                    if t.last != Last::Crossed(Some((index, hit))) {
                        out.push(Record {
                            observer: o.id,
                            target: i,
                            border: border.unwrap_or_default(),
                            content: DomRect::default(),
                            hit: Some((rb, isect, ratio, hit, index)),
                        });
                    }
                }
            }
        }
    }
}

/// The root's rect grown by the margin (fractions of the root's width or height).
fn grow(r: DomRect, m: &[Len; 4]) -> DomRect {
    let (top, right, bottom, left) = (
        m[0].of(r.height),
        m[1].of(r.width),
        m[2].of(r.height),
        m[3].of(r.width),
    );
    DomRect {
        x: r.x - left,
        y: r.y - top,
        width: (r.width + left + right).max(0.0),
        height: (r.height + top + bottom).max(0.0),
    }
}

/// The intersection, the ratio of the target's area it covers, and whether they meet (edge
/// contact counts, as the spec has it).
fn intersect(t: DomRect, r: DomRect) -> (DomRect, f32, bool) {
    let x0 = t.x.max(r.x);
    let y0 = t.y.max(r.y);
    let x1 = (t.x + t.width).min(r.x + r.width);
    let y1 = (t.y + t.height).min(r.y + r.height);
    if x1 < x0 || y1 < y0 {
        return (DomRect::default(), 0.0, false);
    }
    let isect = DomRect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    };
    let area = t.width * t.height;
    let ratio = match area > 0.0 {
        true => (isect.width * isect.height / area).min(1.0),
        false => 1.0,
    };
    (isect, ratio, true)
}

/// Delivers the records [`changed`] found: one callback per observer, its entries in order.
/// Each record is marked reported first, under the borrow; the entries are made and the
/// callbacks run after it is released, as both may run page code.
pub(crate) fn deliver(ctx: &Ctx, s: &Rc<Shared>) -> Result<()> {
    let mut work: Vec<(Record, Persistent<Value<'static>>)> = Vec::new();
    {
        let mut obs = s.observers.borrow_mut();
        let records = std::mem::take(&mut obs.records);
        for r in records {
            let Some(o) = obs.list.iter_mut().find(|o| o.id == r.observer) else {
                continue;
            };
            let Some(t) = o.targets.get_mut(r.target) else {
                continue;
            };
            t.last = match r.hit {
                Some((_, _, _, hit, index)) => Last::Crossed(Some((index, hit))),
                None => Last::Size(r.content.width, r.content.height),
            };
            work.push((r, t.wrapper.clone()));
        }
    }
    let view = bind::dom(ctx, |cx| cx.dom.viewport())?.unwrap_or_default();
    let now = super::window::perf_now(ctx)?;
    let mut batches: Vec<(u32, Array)> = Vec::new();
    for (r, target) in work {
        let e = entry(ctx, s, &r, target.restore(ctx)?, view, now)?;
        let batch = match batches.iter().position(|b| b.0 == r.observer) {
            Some(b) => &batches[b].1,
            None => {
                batches.push((r.observer, Array::new(ctx.clone())?));
                &batches[batches.len() - 1].1
            }
        };
        table::put_item(batch, batch.len(), e.into_value())?;
    }
    for (id, entries) in batches {
        let this = {
            let obs = s.observers.borrow();
            match obs.list.iter().find(|o| o.id == id) {
                Some(o) => o.this.clone(),
                None => continue,
            }
        };
        let this = this.restore(ctx)?;
        let Ok(w) = Wrapper::from_value(&this) else {
            continue;
        };
        let f = table::prop(&events::data(ctx, &w)?, "c")?;
        let Some(f) = f.as_function() else {
            continue;
        };
        let r: Result<Value> = f.call((This(this.clone()), entries, this));
        if r.is_err() {
            super::report(ctx, s);
        }
    }
    Ok(())
}

/// The entry of one record: an `IntersectionObserverEntry` or a `ResizeObserverEntry`.
fn entry<'js>(
    ctx: &Ctx<'js>,
    s: &Shared,
    r: &Record,
    target: Value<'js>,
    view: DomRect,
    now: f64,
) -> Result<Object<'js>> {
    let e = Object::new(ctx.clone())?;
    let num = |v: f32| Value::new_float(ctx.clone(), f64::from(v));
    match r.hit {
        Some((rb, isect, ratio, hit, _)) => {
            e.set_prototype(Some(&node::proto(ctx, s, If::IntersectionObserverEntry)?))?;
            table::put(&e, "target", target)?;
            table::put(&e, "time", Value::new_float(ctx.clone(), now))?;
            table::put(&e, "boundingClientRect", rect(ctx, r.border, view)?)?;
            table::put(&e, "intersectionRect", rect(ctx, isect, view)?)?;
            table::put(&e, "rootBounds", rect(ctx, rb, view)?)?;
            table::put(&e, "intersectionRatio", num(ratio))?;
            table::put(&e, "isIntersecting", Value::new_bool(ctx.clone(), hit))?;
        }
        None => {
            e.set_prototype(Some(&node::proto(ctx, s, If::ResizeObserverEntry)?))?;
            table::put(&e, "target", target)?;
            let (b, c) = (r.border, r.content);
            table::put(&e, "contentRect", rect(ctx, c, DomRect::default())?)?;
            for (k, w, h) in [
                ("borderBoxSize", b.width, b.height),
                ("contentBoxSize", c.width, c.height),
                ("devicePixelContentBoxSize", c.width, c.height),
            ] {
                let size = Object::new(ctx.clone())?;
                table::put(&size, "inlineSize", num(w))?;
                table::put(&size, "blockSize", num(h))?;
                let list = Array::new(ctx.clone())?;
                table::put_item(&list, 0, size.into_value())?;
                table::put(&e, k, list.into_value())?;
            }
        }
    }
    Ok(e)
}

/// A `DOMRect`-shaped object of `r` in viewport coordinates (`view`'s origin is the scroll).
fn rect<'js>(ctx: &Ctx<'js>, r: DomRect, view: DomRect) -> Result<Value<'js>> {
    let o = Object::new(ctx.clone())?;
    let (x, y, w, h) = (
        f64::from(r.x - view.x),
        f64::from(r.y - view.y),
        f64::from(r.width),
        f64::from(r.height),
    );
    for (k, v) in [
        ("x", x),
        ("left", x),
        ("y", y),
        ("top", y),
        ("width", w),
        ("height", h),
        ("right", x + w),
        ("bottom", y + h),
    ] {
        table::put(&o, k, Value::new_float(ctx.clone(), v))?;
    }
    Ok(o.into_value())
}

impl Observers {
    fn total(&self) -> usize {
        self.list.iter().map(|o| o.targets.len()).sum()
    }

    /// Keeps the observations `keep` accepts; an observer left with none goes. Their bytes
    /// leave the meter.
    fn retain(&mut self, meter: &JsMeter, keep: impl Fn(&Observer, &Target) -> bool) {
        let mut freed = 0;
        for o in &mut self.list {
            let before = o.targets.len();
            let mut targets = std::mem::take(&mut o.targets);
            targets.retain(|t| keep(o, t));
            o.targets = targets;
            freed += (before - o.targets.len()) * TARGET_BYTES;
        }
        for o in &self.list {
            if o.targets.is_empty() {
                freed += kind_bytes(&o.kind);
            }
        }
        self.list.retain(|o| !o.targets.is_empty());
        meter.sub(freed);
        // Records name observations by index: stale once any went; and the cap may log again.
        if freed > 0 {
            self.records.clear();
            self.full = false;
        }
    }

    /// Drops every observation (the page's reset).
    pub(crate) fn clear(&mut self, meter: &JsMeter) {
        self.retain(meter, |_, _| false);
    }
}
