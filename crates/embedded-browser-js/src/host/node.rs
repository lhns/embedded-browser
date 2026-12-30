//! Node wrappers, the weak identity map and tree anchors (docs/js/j2-design.md, section 3).
//!
//! - **One wrapper per node:** the map from handle to wrapper holds no reference; a wrapper's
//!   finalizer removes its entry.
//! - **Anchors keep wrappers alive:** each wrapper references the anchor of its node's tree
//!   (the document's wrapper, which the host roots, or the wrapper of a detached tree's root),
//!   and the anchor references each of its members. Both edges are reported to QuickJS's cycle
//!   collector, so a detached tree's wrappers are freed together once nothing outside the tree
//!   reaches any of them. A root anchors itself with no edge (`anchor: None`), so a throwaway
//!   `createElement` is freed by reference counting alone.
//! - **Anchors move at mutation time** ([`adopt`]), and the sweep frees detached subtrees no
//!   wrapper reaches ([`sweep`]): by the invariant above that is a root without a wrapper.
//!
//! Neither the map nor any `NodeObj` is borrowed across a JS allocation or a `Value` drop: either
//! can run a finalizer, which removes a map entry.

use std::collections::HashMap;
use std::rc::Rc;

use embedded_browser::{Dom, NodeHandle, NodeKind};
use rquickjs::class::{JsClass, Trace, Tracer, Writable};
use rquickjs::{
    Class, Constructor, Ctx, Error, JsLifetime, Object, Persistent, Result, Value, qjs,
};

use super::Shared;
use super::bind::{self, If, shared};
use super::document::document_base;
use super::table::{self, Argv, string, to_string};

pub(crate) type Wrapper<'js> = Class<'js, NodeObj<'js>>;

/// A node's wrapper, or (with no node) the window's event target.
pub(crate) struct NodeObj<'js> {
    pub(crate) node: Option<NodeHandle>,
    /// The anchor of the node's tree; `None` for an anchor itself (the document, a detached
    /// root) and the window.
    pub(crate) anchor: Option<Wrapper<'js>>,
    /// An anchor's members: every other wrapper of its tree.
    pub(crate) members: Vec<(NodeHandle, Wrapper<'js>)>,
    /// JS data kept on the wrapper: listeners, handlers, views (`events.rs`, `views.rs`).
    pub(crate) data: Option<Object<'js>>,
    /// Its custom element state (`custom.rs`): 0 undefined, `custom::FAILED`, else one more
    /// than its definition's index.
    #[cfg(feature = "js-custom-elements")]
    pub(crate) ce: std::cell::Cell<u16>,
    serial: u32,
    host: Option<Rc<Shared>>,
}

impl<'js> NodeObj<'js> {
    /// The window's event target.
    pub(crate) fn window() -> Self {
        Self {
            node: None,
            anchor: None,
            members: Vec::new(),
            data: None,
            #[cfg(feature = "js-custom-elements")]
            ce: Default::default(),
            serial: 0,
            host: None,
        }
    }
}

impl Drop for NodeObj<'_> {
    fn drop(&mut self) {
        if let (Some(node), Some(host)) = (self.node, self.host.take()) {
            host.forget(node, self.serial);
        }
    }
}

// SAFETY: the only lifetime is 'js, and it is replaced as a whole.
unsafe impl<'js> JsLifetime<'js> for NodeObj<'js> {
    type Changed<'to> = NodeObj<'to>;
}

impl<'js> Trace<'js> for NodeObj<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        self.anchor.trace(tracer);
        for (_, w) in &self.members {
            w.trace(tracer);
        }
        self.data.trace(tracer);
    }
}

impl<'js> JsClass<'js> for NodeObj<'js> {
    const NAME: &'static str = "Node";
    type Mutable = Writable;
    fn constructor(_ctx: &Ctx<'js>) -> Result<Option<Constructor<'js>>> {
        Ok(None)
    }
}

/// What one wrapper costs outside the JS heap: the class cell, its map entry and its member
/// entry, with the containers' growth room. Counted on the JS meter, so the page budget sees
/// it (docs/js/j2-design.md section 4).
pub(crate) const WRAPPER_BYTES: usize = std::mem::size_of::<NodeObj>()
    + 16
    + 2 * (std::mem::size_of::<(NodeHandle, (qjs::JSValue, u32))>() + 1)
    + 2 * std::mem::size_of::<(NodeHandle, Wrapper)>();

impl Shared {
    /// A wrapper's finalizer: its map entry goes, and its bytes leave the meter.
    fn forget(&self, node: NodeHandle, serial: u32) {
        self.meter.sub(WRAPPER_BYTES);
        let Ok(st) = self.dom.try_borrow() else {
            return;
        };
        if let Ok(mut ids) = st.ids.try_borrow_mut()
            && ids.get(&node).is_some_and(|e| e.1 == serial)
        {
            ids.remove(&node);
        }
    }

    /// Whether `node` has a live wrapper.
    pub(crate) fn knows(&self, node: NodeHandle) -> bool {
        self.dom.borrow().ids.borrow().contains_key(&node)
    }
}

/// The wrapper of `node` if it has one.
pub(crate) fn known<'js>(ctx: &Ctx<'js>, s: &Shared, node: NodeHandle) -> Option<Wrapper<'js>> {
    let raw = s.dom.borrow().ids.borrow().get(&node).map(|e| e.0)?;
    // SAFETY: an entry is removed by its wrapper's finalizer, so `raw` is a live object; the
    // dup makes the reference ours.
    let v = unsafe { Value::from_raw(ctx.clone(), qjs::JS_DupValue(ctx.as_raw().as_ptr(), raw)) };
    Wrapper::from_value(&v).ok()
}

/// The root of `node`'s tree (the document for a node in it); a shadow root for a node in a
/// shadow tree (what `getRootNode()` returns, and the shim's view of a shadow tree).
pub(crate) fn local_root(d: &dyn Dom, mut node: NodeHandle) -> NodeHandle {
    while let Some(p) = d.parent(node) {
        node = p;
    }
    node
}

/// The anchor root of `node`: [`local_root`], except that a shadow tree belongs to its host's
/// anchor, so its wrappers live and die with the host's tree (never swept alone).
pub(crate) fn tree_root(d: &dyn Dom, node: NodeHandle) -> NodeHandle {
    #[cfg(feature = "js-shadow-dom")]
    {
        let mut node = local_root(d, node);
        while let Some(h) = d.shadow_host(node) {
            node = local_root(d, h);
        }
        node
    }
    #[cfg(not(feature = "js-shadow-dom"))]
    local_root(d, node)
}

/// The wrapper of `node`, made on first use, in its tree's anchor; `None` for a handle that
/// no longer resolves.
pub(crate) fn wrap<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    node: NodeHandle,
) -> Result<Option<Wrapper<'js>>> {
    if let Some(w) = known(ctx, s, node) {
        return Ok(Some(w));
    }
    let facts = bind::cx(ctx, s, |cx| {
        let d = &*cx.dom;
        let kind = d.kind(node)?;
        Some((kind, d.tag(node), tree_root(d, node), d.document()))
    })?;
    let Some((kind, tag, root, doc)) = facts else {
        return Ok(None);
    };
    let anchor = match root == node {
        true => None,
        false => wrap(ctx, s, root)?,
    };
    let proto = proto(ctx, s, iface_of(kind, tag.as_deref()))?;
    wrapper(ctx, s, node, anchor, proto, node == doc).map(Some)
}

/// A new wrapper of a node that has none, with `proto`.
pub(crate) fn wrapper<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    node: NodeHandle,
    anchor: Option<Wrapper<'js>>,
    proto: Object<'js>,
    document: bool,
) -> Result<Wrapper<'js>> {
    if !s.meter.fits(WRAPPER_BYTES) {
        return Err(Error::Allocation);
    }
    let serial = s.dom.borrow().next_serial();
    let obj = NodeObj {
        node: Some(node),
        anchor: anchor.clone(),
        members: Vec::new(),
        data: None,
        #[cfg(feature = "js-custom-elements")]
        ce: Default::default(),
        serial,
        host: Some(s.clone()),
    };
    // Counted first: a failed instance drops `obj`, whose finalizer takes the bytes back.
    s.meter.add(WRAPPER_BYTES);
    let w = Class::instance_proto(obj, proto)?;
    #[cfg(test)]
    super::check_budget(&s.meter);
    s.dom
        .borrow()
        .ids
        .borrow_mut()
        .insert(node, (w.as_raw(), serial));
    if let Some(a) = &anchor {
        a.borrow_mut().members.push((node, w.clone()));
    }
    if document {
        let p = Persistent::save(ctx, w.clone());
        let old = s.dom.borrow().document.replace(Some(p));
        drop(old);
    }
    Ok(w)
}

/// Whether `w` is a made document's root (`createHTMLDocument`, `DOMParser`).
pub(crate) fn is_made_document<'js>(ctx: &Ctx<'js>, s: &Shared, w: &Wrapper<'js>) -> Result<bool> {
    let made = proto(ctx, s, If::MadeDocument)?;
    let v = w.clone().into_value();
    Ok(v.as_object().and_then(|o| o.get_prototype()) == Some(made))
}

/// The prototype of interface `i`.
pub(crate) fn proto<'js>(ctx: &Ctx<'js>, s: &Shared, i: If) -> Result<Object<'js>> {
    let p = s.dom.borrow().protos.borrow().get(i as usize).cloned();
    p.ok_or_else(|| rquickjs::Exception::throw_internal(ctx, "no prototype"))?
        .restore(ctx)
}

/// The prototype for `new X()` with `new.target` `target`: its own (a subclass's), else the
/// interface `i`'s.
pub(crate) fn new_target_proto<'js>(
    ctx: &Ctx<'js>,
    s: &Shared,
    target: &Value<'js>,
    i: If,
) -> Result<Object<'js>> {
    match table::target_proto(target) {
        Some(p) => Ok(p),
        None => proto(ctx, s, i),
    }
}

/// `new EventTarget()`, and `super()` of a class that extends it: a target without a node.
pub(crate) fn new_target<'js>(
    ctx: &Ctx<'js>,
    target: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let proto = new_target_proto(ctx, &s, target, If::EventTarget)?;
    Ok(Class::instance_proto(NodeObj::window(), proto)?.into_value())
}

/// The interface of a node, from its kind and tag.
fn iface_of(kind: NodeKind, tag: Option<&str>) -> If {
    match kind {
        NodeKind::Document => If::Document,
        NodeKind::Fragment => If::DocumentFragment,
        NodeKind::Text => If::Text,
        NodeKind::Comment => If::Comment,
        _ => match tag.unwrap_or("") {
            "form" => If::HTMLFormElement,
            "input" => If::HTMLInputElement,
            "select" => If::HTMLSelectElement,
            "textarea" => If::HTMLTextAreaElement,
            "button" => If::HTMLButtonElement,
            "option" => If::HTMLOptionElement,
            "a" => If::HTMLAnchorElement,
            "iframe" => If::HTMLIFrameElement,
            "link" => If::HTMLLinkElement,
            "div" => If::HTMLDivElement,
            "span" => If::HTMLSpanElement,
            "p" => If::HTMLParagraphElement,
            "pre" => If::HTMLPreElement,
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => If::HTMLHeadingElement,
            "ul" => If::HTMLUListElement,
            "ol" => If::HTMLOListElement,
            "li" => If::HTMLLIElement,
            "style" => If::HTMLStyleElement,
            "meta" => If::HTMLMetaElement,
            "body" => If::HTMLBodyElement,
            "html" => If::HTMLHtmlElement,
            "head" => If::HTMLHeadElement,
            "label" => If::HTMLLabelElement,
            "video" => If::HTMLVideoElement,
            "canvas" => If::HTMLCanvasElement,
            "img" => If::HTMLImageElement,
            "source" => If::HTMLSourceElement,
            "template" => If::HTMLTemplateElement,
            "dialog" => If::HTMLDialogElement,
            "table" => If::HTMLTableElement,
            #[cfg(feature = "js-modules")]
            "script" => If::HTMLScriptElement,
            #[cfg(feature = "js-shadow-shim")]
            "slot" => If::HTMLSlotElement,
            _ => If::HTMLElement,
        },
    }
}

/// Gives `x` a wrapper before a change makes it a detached root, if its subtree has any: the
/// fallible part comes first, so an out-of-memory error cannot leave wrappers in a tree whose
/// root has none (the sweep would free it).
pub(crate) fn prepare_root(ctx: &Ctx, s: &Rc<Shared>, x: NodeHandle) -> Result<()> {
    if known(ctx, s, x).is_some() {
        return Ok(());
    }
    let nodes = bind::cx(ctx, s, |cx| subtree(&*cx.dom, x))?;
    if nodes.iter().any(|&n| s.knows(n)) {
        wrap(ctx, s, x)?;
    }
    Ok(())
}

/// Re-anchor the wrappers of `x`'s subtree after a mutation moved it out of the tree rooted
/// at `old_root`. A subtree that became a detached root with no wrapper in it is freed at once,
/// since nothing can reach it.
pub(crate) fn adopt(ctx: &Ctx, s: &Rc<Shared>, x: NodeHandle, old_root: NodeHandle) -> Result<()> {
    let Some(root) = bind::cx(ctx, s, |cx| {
        cx.dom.exists(x).then(|| tree_root(&*cx.dom, x))
    })?
    else {
        return Ok(());
    };
    if root == old_root {
        return Ok(());
    }
    let mut found: Vec<Wrapper> = Vec::new();
    match known(ctx, s, x) {
        // A detached root: its anchor's members are its tree's wrappers.
        Some(wx) if old_root == x => {
            found.extend(wx.borrow().members.iter().map(|(_, w)| w.clone()));
            found.push(wx);
        }
        _ => {
            let nodes = bind::cx(ctx, s, |cx| subtree(&*cx.dom, x))?;
            found.extend(nodes.into_iter().filter_map(|n| known(ctx, s, n)));
        }
    }
    if found.is_empty() {
        // With observers it waits for the sweep: a record of the removal may name it.
        if root == x && !s.mutations.borrow().is_on() {
            bind::cx(ctx, s, |cx| cx.dom.release(x))?;
        }
        return Ok(());
    }
    let Some(target) = wrap(ctx, s, root)? else {
        return Ok(());
    };
    move_to(&found, &target);
    Ok(())
}

fn key(n: NodeHandle) -> u64 {
    u64::from(n.idx) | (u64::from(n.generation) << 32)
}

/// A set of handles, as a sorted list (no second hash-table instance in the image).
struct Keys(Vec<u64>);

impl Keys {
    fn of(nodes: impl IntoIterator<Item = NodeHandle>) -> Self {
        let mut v: Vec<u64> = nodes.into_iter().map(key).collect();
        v.sort_unstable();
        Self(v)
    }

    fn contains(&self, n: &NodeHandle) -> bool {
        self.0.binary_search(&key(*n)).is_ok()
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Moves `found` from their anchors to `target`.
fn move_to<'js>(found: &[Wrapper<'js>], target: &Wrapper<'js>) {
    let moving = Keys::of(found.iter().filter_map(|w| w.borrow().node));
    let mut olds: Vec<Wrapper> = Vec::new();
    for w in found {
        let a = w.borrow().anchor.clone();
        // A moving root is an old anchor too: its members leave it.
        let a = a.or_else(|| (!w.borrow().members.is_empty()).then(|| w.clone()));
        if let Some(a) = a
            && !olds.contains(&a)
        {
            olds.push(a);
        }
    }
    // Values taken out are dropped once no wrapper is borrowed.
    let mut trash: Vec<Wrapper> = Vec::new();
    for a in &olds {
        let mut a = a.borrow_mut();
        let members = std::mem::take(&mut a.members);
        for (n, m) in members {
            match moving.contains(&n) {
                true => trash.push(m),
                false => a.members.push((n, m)),
            }
        }
    }
    let target_node = target.borrow().node;
    let mut joined = Vec::with_capacity(found.len());
    for w in found {
        let node = w.borrow().node;
        let next = match node == target_node {
            true => None,
            false => {
                joined.extend(node.map(|n| (n, w.clone())));
                Some(target.clone())
            }
        };
        let prev = std::mem::replace(&mut w.borrow_mut().anchor, next);
        trash.extend(prev);
    }
    target.borrow_mut().members.extend(joined);
    drop(trash);
}

/// `x` and its descendants, without recursion (the walk may run at the JS stack limit). With
/// shadow DOM a host's shadow root (and its tree) follows the host.
pub(crate) fn subtree(d: &dyn Dom, x: NodeHandle) -> Vec<NodeHandle> {
    let mut out = Vec::new();
    let mut stack = vec![x];
    while let Some(n) = stack.pop() {
        out.push(n);
        stack.extend(d.children(n).into_iter().rev());
        #[cfg(feature = "js-shadow-dom")]
        stack.extend(d.shadow_root(n));
    }
    out
}

/// Note a node that JS created or detached: the sweep frees it once nothing reaches it.
pub(crate) fn note_root(s: &Shared, node: NodeHandle) {
    s.dom.borrow().roots.borrow_mut().push(node);
}

/// Frees the detached subtrees that no wrapper reaches: a detached root without a wrapper
/// (a wrapper anywhere in a detached tree implies one on its root, its anchor).
pub(crate) fn sweep(s: &Shared, d: &mut dyn Dom) {
    let mut roots = std::mem::take(&mut *s.dom.borrow().roots.borrow_mut());
    roots.sort_unstable_by_key(|&n| key(n));
    roots.dedup();
    roots.retain(|&r| {
        if !d.exists(r) || d.parent(r).is_some() || d.is_connected(r) {
            return false;
        }
        if s.knows(r) {
            return true;
        }
        // Forgotten whatever it returns: template content goes with its template.
        d.release(r);
        false
    });
    s.dom.borrow().roots.borrow_mut().extend(roots);
    // Observers' registrations do not keep their targets: those just freed lose them.
    super::mutation::forget_dead(s, d);
}

/// Frees every detached subtree JS made or detached (the page's scripts stop).
pub(crate) fn release_all(s: &Shared, d: &mut dyn Dom) {
    let roots = std::mem::take(&mut *s.dom.borrow().roots.borrow_mut());
    for r in roots {
        if d.exists(r) && d.parent(r).is_none() && !d.is_connected(r) {
            d.release(r);
        }
    }
}

/// Drops the document anchor's members whose node is gone (cut by the ledger), so they become
/// collectible instead of living until navigation.
pub(crate) fn prune(ctx: &Ctx, s: &Shared) -> Result<()> {
    let doc = s.dom.borrow().document.borrow().clone();
    let Some(doc) = doc else { return Ok(()) };
    let doc = doc.restore(ctx)?;
    let handles: Vec<NodeHandle> = doc.borrow().members.iter().map(|(n, _)| *n).collect();
    let dead = Keys::of(bind::cx(ctx, s, |cx| {
        handles
            .into_iter()
            .filter(|&n| !cx.dom.exists(n))
            .collect::<Vec<_>>()
    })?);
    if dead.is_empty() {
        return Ok(());
    }
    let members = std::mem::take(&mut doc.borrow_mut().members);
    let (gone, kept): (Vec<_>, Vec<_>) = members.into_iter().partition(|(n, _)| dead.contains(n));
    doc.borrow_mut().members = kept;
    drop(gone);
    Ok(())
}

/// What the bindings keep outside the JS heap. Everything here that roots JS values is cleared
/// before the context is freed. Each part has its own cell, so a finalizer can remove a map
/// entry while other parts are in use.
#[derive(Default)]
pub(crate) struct DomState {
    /// Handle to wrapper, weak: the raw object and the wrapper's serial.
    ids: std::cell::RefCell<HashMap<NodeHandle, (qjs::JSValue, u32)>>,
    serial: std::cell::Cell<u32>,
    /// The CSSOM objects that have a live twin (`cssom.rs`): the raw object, weak, cleared by
    /// the object's finalizer.
    pub(crate) css: std::cell::RefCell<HashMap<super::cssom::Key, qjs::JSValue>>,
    /// The document's wrapper, which roots the document anchor.
    pub(crate) document: std::cell::RefCell<Option<Persistent<Wrapper<'static>>>>,
    /// The window's event target.
    pub(crate) window: std::cell::RefCell<Option<Persistent<Wrapper<'static>>>>,
    /// The interfaces' prototypes, by [`If`].
    pub(crate) protos: std::cell::RefCell<Vec<Persistent<Object<'static>>>>,
    /// Detached roots for the sweep.
    pub(crate) roots: std::cell::RefCell<Vec<NodeHandle>>,
    /// Values the bindings keep: the views' method objects, the stub, the page's original
    /// `Function` and `Proxy` (`bind::Keep`).
    pub(crate) kept: std::cell::RefCell<Vec<Option<Persistent<Value<'static>>>>>,
    /// Stub names logged on this page.
    pub(crate) logged: std::cell::RefCell<Vec<&'static str>>,
    /// Forms whose `submit` event is being fired (`requestSubmit` inside the handler does
    /// nothing).
    pub(crate) submitting: std::cell::RefCell<Vec<NodeHandle>>,
    /// Elements whose `click()` is running (the "click in progress flag": a `click()` of the
    /// same element inside its handlers does nothing).
    pub(crate) clicking: std::cell::RefCell<Vec<NodeHandle>>,
    /// `document.readyState`: 0 loading, 1 interactive, 2 complete.
    pub(crate) ready: std::cell::Cell<u8>,
    /// A shadow root or a constructed sheet exists on the page (`shadow.rs`).
    #[cfg(feature = "js-shadow-dom")]
    pub(crate) shadow_on: std::cell::Cell<bool>,
    /// Some `slotchange` listener exists: slot changes are asked for after bound calls.
    #[cfg(feature = "js-shadow-dom")]
    pub(crate) slot_watch: std::cell::Cell<bool>,
    /// Slots to fire `slotchange` at, in order, and whether the microtask that fires them is
    /// queued.
    #[cfg(feature = "js-shadow-dom")]
    pub(crate) slots_pending: std::cell::RefCell<Vec<NodeHandle>>,
    #[cfg(feature = "js-shadow-dom")]
    pub(crate) slots_queued: std::cell::Cell<bool>,
    /// Engine sheets whose objects were collected, to release at the next checkpoint.
    #[cfg(feature = "js-shadow-dom")]
    pub(crate) sheets_dead: std::cell::RefCell<Vec<embedded_browser::SheetHandle>>,
    /// The custom element registry's Rust side.
    #[cfg(feature = "js-custom-elements")]
    pub(crate) custom: std::cell::RefCell<super::custom::Registry>,
}

impl DomState {
    pub(crate) fn clear(&mut self) {
        // Moved out first: dropping them may run finalizers that look at the map.
        let document = self.document.take();
        let window = self.window.take();
        let protos = self.protos.take();
        let kept = self.kept.take();
        drop((document, window, protos, kept));
        self.roots.take();
        self.logged.take();
        self.submitting.take();
        self.clicking.take();
        #[cfg(feature = "js-shadow-dom")]
        {
            self.sheets_dead.take();
            self.slots_pending.take();
            self.slots_queued.set(false);
        }
        #[cfg(feature = "js-custom-elements")]
        self.custom.take();
    }

    /// Live wrappers.
    #[cfg(any(test, not(target_os = "espidf")))]
    pub(crate) fn count(&self) -> usize {
        self.ids.borrow().len()
    }

    fn next_serial(&self) -> u32 {
        let n = self.serial.get().wrapping_add(1);
        self.serial.set(n);
        n
    }
}

#[cfg(any(test, not(target_os = "espidf")))]
impl DomState {
    /// The live wrappers (tests, measurement).
    pub(crate) fn live<'js>(&self, ctx: &Ctx<'js>) -> Vec<Wrapper<'js>> {
        let raws: Vec<qjs::JSValue> = self.ids.borrow().values().map(|e| e.0).collect();
        raws.into_iter()
            .filter_map(|raw| {
                // SAFETY: an entry is removed by its wrapper's finalizer, so `raw` is live.
                let v = unsafe {
                    Value::from_raw(ctx.clone(), qjs::JS_DupValue(ctx.as_raw().as_ptr(), raw))
                };
                Wrapper::from_value(&v).ok()
            })
            .collect()
    }
}

// ---- node members ----

pub(super) fn node_name(d: &dyn Dom, n: NodeHandle) -> String {
    match d.kind(n) {
        Some(NodeKind::Element) => d.tag(n).unwrap_or_default().to_ascii_uppercase(),
        Some(NodeKind::Text) => "#text".into(),
        Some(NodeKind::Comment) => "#comment".into(),
        Some(NodeKind::Document) => "#document".into(),
        Some(NodeKind::Fragment) => "#document-fragment".into(),
        _ => String::new(),
    }
}

/// `isConnected`: in the page's document, or in a made document's tree.
pub(super) fn is_connected<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let Some(n) = bind::node_of(this)? else {
        return Ok(Value::new_bool(ctx.clone(), false));
    };
    // In the page: no walk to the root (the common case, read in tight loops).
    let root = bind::cx(ctx, &s, |cx| {
        let d = &*cx.dom;
        (!d.is_connected(n)).then(|| tree_root(d, n))
    })?;
    let Some(root) = root else {
        return Ok(Value::new_bool(ctx.clone(), true));
    };
    let made = match known(ctx, &s, root) {
        Some(w) => is_made_document(ctx, &s, &w)?,
        None => false,
    };
    Ok(Value::new_bool(ctx.clone(), made))
}

/// `ownerDocument`: the made document whose tree holds the node, else the page's document.
/// A node made by a made document's `createElement` reports the page's until it is inserted;
/// one taken out of its tree reports the page's too.
pub(super) fn owner_document<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let Some(n) = bind::node_of(this)? else {
        return Ok(Value::new_null(ctx.clone()));
    };
    let (root, kind, doc) = bind::cx(ctx, &s, |cx| {
        let d = &*cx.dom;
        (local_root(d, n), d.kind(n), d.document())
    })?;
    if kind == Some(NodeKind::Document) {
        return Ok(Value::new_null(ctx.clone()));
    }
    if let Some(w) = known(ctx, &s, root)
        && is_made_document(ctx, &s, &w)?
    {
        return Ok(match root == n {
            true => Value::new_null(ctx.clone()),
            false => w.into_value(),
        });
    }
    bind::wrap(ctx, &s, Some(doc))
}

/// `href` of `<a>` and `<link>`: the attribute resolved against the document's base URL; as
/// written when it does not parse, `""` when absent.
pub(super) fn href<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let Some(raw) = bind::on_node(ctx, this, |d, n| d.attr(n, "href"))?.flatten() else {
        return string(ctx, "");
    };
    let joined = url::Url::parse(&document_base(ctx)?)
        .and_then(|b| b.join(raw.trim()))
        .map(String::from);
    string(ctx, joined.as_deref().unwrap_or(&raw))
}

/// `nodeValue`: the data of a text or comment, `null` for any other node.
pub(super) fn node_value<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let data = bind::on_node(ctx, this, |d, n| {
        matches!(d.kind(n), Some(NodeKind::Text | NodeKind::Comment)).then(|| d.text(n))
    })?
    .flatten();
    match data {
        Some(t) => string(ctx, &t),
        None => Ok(Value::new_null(ctx.clone())),
    }
}

/// Setting `nodeValue` sets a text's or comment's data (`null` as `""`) and does nothing on
/// other nodes.
pub(super) fn set_node_value<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    let s = if v.is_null() {
        String::new()
    } else {
        to_string(v)?
    };
    let r = table::retrying(ctx, || {
        bind::on_node_mut(ctx, this, |d, n| match d.kind(n) {
            Some(NodeKind::Text | NodeKind::Comment) => d.set_text(n, &s),
            _ => Ok(()),
        })
    })?;
    r.transpose().map_err(|e| bind::dom_error(ctx, e)).map(drop)
}
