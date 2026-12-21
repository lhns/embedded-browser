//! The script side of a page (docs/js/j2-design.md, sections 2-4 and 6): its script state, the
//! [`Dom`] facade over Blitz's `DocumentMutator`, the [`HostNet`] the host requests through,
//! and the tree scans that find a page's scripts.
//!
//! - **Charge:** nodes that scripts create or detach, and attribute bytes they write, are
//!   charged to the page heap (`charge`), as `cost::detached_cost` per detached node and
//!   2 B per attribute byte of connected nodes. `fit_page` recomputes it, includes it in the
//!   ledger and the cut's budget; between resolves the facade keeps it up to date and fails a
//!   call that would pass the room left.
//! - **Detach, not drop:** removals only detach; `release` frees a detached subtree, deferred
//!   to the end of an event dispatch so Blitz's driver never indexes a freed node.
//! - **Slab:** slots that the facade's nodes take beyond the parse's high-water mark are
//!   counted (`slab_extra`), so the cut charges the emptied slots of the real slab. Creates
//!   stop at `Limits::dom_nodes` slots, and one that would grow the slab's buffer needs room
//!   for the new buffer.
//! - **Settling:** between two cut checks the charge only grows (`fresh` keeps what was
//!   inserted, whatever left again), so when a write would not fit, or the JS limit gets
//!   tight, the facade recounts the page from the tree (`settle`) before it decides.
//! - **The JS share:** a write must leave the scripts their live bytes and a slack more
//!   (`DomState::claim`), so the page's own writes never leave the JS heap out of memory.

use std::collections::HashMap;

use blitz_dom::{BaseDocument, LocalName, Node, NodeData, NodeId, QualName, local_name, ns};

use crate::blob::BlobStore;
use crate::computed;
use crate::cost;
use crate::engine::lock;
use crate::events::NodeHandle;
#[cfg(feature = "shadow-dom")]
use crate::events::SheetHandle;
use crate::net::{Message, Net, NetError, ReqId, Request, Response, StreamKind};
use crate::phase::{self, timed};
use crate::script::{Dom, DomError, DomRect, HostNet, NodeKind, PageScript, Pseudo, js_slack};

/// The HTTP cache over the wire layer, which also reaches the store.
pub(crate) trait StoreNet: Net {
    fn store(&mut self) -> &mut dyn BlobStore;
    /// The cookie jar and the clock it reads (`document.cookie`).
    fn jar(&mut self) -> Option<(&mut crate::cookies::Jar, u64)>;
}

/// The engine's `Net`: [`StoreNet`] under the host's request routing (`route.rs`).
pub(crate) trait EngineNet: Net {
    fn store(&mut self) -> &mut dyn BlobStore;
    /// Start a request for the host; its completion comes from [`next_host`](Self::next_host)
    /// only.
    fn fetch_host(&mut self, request: Request) -> ReqId;
    fn next_host(&mut self) -> Option<(ReqId, Result<Response, NetError>)>;
    /// A navigation: cancel the host's requests in flight and forget finished ones.
    fn clear_host(&mut self);
    /// The host's requests in flight or finished and not taken yet.
    fn host_requests(&self) -> usize;
    /// The cookie jar and the clock it reads (`document.cookie`).
    fn jar(&mut self) -> Option<(&mut crate::cookies::Jar, u64)>;
}

/// The host's open streams with their kind (`true`: a WebSocket). A handful at most, so a list
/// (smaller than a hash map).
#[derive(Default)]
pub(crate) struct Streams(Vec<(ReqId, bool)>);

impl Streams {
    pub fn insert(&mut self, id: ReqId, ws: bool) {
        self.remove(&id);
        self.0.push((id, ws));
    }

    pub fn get(&self, id: &ReqId) -> Option<&bool> {
        self.0.iter().find(|(i, _)| i == id).map(|(_, w)| w)
    }

    pub fn contains_key(&self, id: &ReqId) -> bool {
        self.get(id).is_some()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn remove(&mut self, id: &ReqId) {
        self.0.retain(|(i, _)| i != id);
    }

    pub fn keys(&self) -> impl Iterator<Item = &ReqId> {
        self.0.iter().map(|(i, _)| i)
    }
}

/// Where a document's scripts are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Phase {
    /// No scripts run on this document: no host, the policy, no script, or one was dropped.
    #[default]
    Off,
    /// The scripts may run; the first cut decides.
    Pending,
    /// The first cut kept every script with the reservation: collect them.
    Collect,
    /// Waiting for `src` scripts.
    Fetching,
    /// The scripts ran; `load` is still to come.
    Started,
    Loaded,
}

/// A collected script: its element, its URL if external, and its text once in (`None` while
/// it is fetched, `Some(None)` if it failed).
pub(crate) struct Slot {
    pub node: NodeId,
    pub src: Option<String>,
    pub source: Option<Option<String>>,
    /// A module script (only when the host runs modules).
    pub module: bool,
}

/// One document's script state. Replaced at every navigation.
#[derive(Default)]
pub(crate) struct JsPage {
    pub phase: Phase,
    /// The host started on this document: its context exists until `unload`.
    pub ran: bool,
    /// The charge counted in the ledger by the last cut check.
    pub charged: usize,
    /// `Limits::js_heap` once the scripts run, else 0: held out of the cut's budget.
    pub reserve: usize,
    pub scripts: Vec<Slot>,
    /// Bytes of script source collected.
    pub source_bytes: usize,
    /// `src` fetches in flight, by request, with their slot.
    pub script_reqs: HashMap<ReqId, usize>,
    /// The host's script fetches in flight (`HostNet::fetch_script`): they follow the `src`
    /// rule, not the same-origin one.
    pub host_scripts: Vec<ReqId>,
    /// The host's open streams (`true`: a WebSocket, which delivers its `Closed` after
    /// `close`). Events of any other stream are dropped.
    pub streams: Streams,
    /// The document's URL: the origin requests must match.
    pub url: String,
    pub dom: DomState,
    /// A navigation the host asked for (`HostNet::navigate`), run after its call: the
    /// resolved URL, or a step back.
    pub nav: Option<Nav>,
    /// For `change` on text fields: the focused field and its value when it got focus.
    pub focus_value: Option<(NodeId, String)>,
    /// For `change` on checkboxes and radios: their checkedness before a click.
    pub toggles: Vec<(NodeId, bool)>,
}

/// What the host asked the page to do (`HostNet::navigate`, `HostNet::back`).
pub(crate) enum Nav {
    Load(url::Url),
    Back,
}

impl JsPage {
    /// Whether the host gets events, responses and tasks.
    pub fn running(&self) -> bool {
        matches!(self.phase, Phase::Started | Phase::Loaded)
    }
}

/// What the facade keeps between calls.
#[derive(Default)]
pub(crate) struct DomState {
    /// Detached subtrees that scripts created or detached (some may have been inserted since).
    pub roots: Vec<NodeId>,
    /// Their charge.
    pub detached: usize,
    /// Bytes scripts wrote that the layout bound does not count, per node: attributes, comment
    /// text, inline style. Counted while the node is connected (a detached node's are in its
    /// detached charge).
    pub written: HashMap<NodeId, usize>,
    /// `written` of the connected nodes.
    pub written_connected: usize,
    /// Charge of nodes connected (and text written) since the last cut check: the next one
    /// counts them as laid out.
    pub fresh: usize,
    /// What the text written since the last check will add to the page's terms (`fresh`
    /// holds it).
    pub bound: cost::WriteBound,
    /// Room for the charge and the live JS bytes together, set before each host call: the page
    /// budget less everything else (docs/js/j2-design.md, section 4).
    pub room: usize,
    /// The script engine's heap: its live bytes count against `room`, and its limit is what
    /// the charge leaves of it.
    pub meter: crate::script::JsMeter,
    pub script_bytes: usize,
    /// Highest node slot known allocated, and the slots allocated past the parse's.
    pub slab_top: u32,
    pub slab_extra: usize,
    /// Highest slot seen in the slab, the layout's own nodes included (`top_slot`), and the
    /// most slots facade creates may fill (`Limits::dom_nodes`).
    pub top: u32,
    pub dom_nodes: usize,
    /// Nodes the parse created (`PageCut::nodes`), for the slab term.
    pub parsed: usize,
    /// The page's layout and slab terms of the ledger: set by the cut check, recounted by
    /// `settle`. `laid_at_call` is what `room` was computed with.
    pub laid: usize,
    pub laid_at_call: usize,
    /// Whether `laid` holds the renderer's glyph base (the page shows a glyph): a later cut's
    /// note needs less room then (`cost::note_room`).
    pub laid_glyphs: bool,
    /// Charge changes so far, and the count at the last recount: no recount without a change.
    pub changes: u64,
    pub settled_at: u64,
    /// The longest string that crossed the facade on this page, either way (at most
    /// `script_bytes`): a script that reads and writes the page in strings that long needs
    /// that much JS heap for each copy it makes.
    pub crossing: std::cell::Cell<usize>,
    /// Some write happened: restyle and lay out.
    pub mutated: bool,
    /// The engine clock at the host call's entry (ms), for the style flush's animation time.
    pub now_ms: u64,
    /// Styles may be stale: set at each host call's entry and by every write, cleared by the
    /// flush of a computed-style read, so reads in a row restyle once.
    pub style_stale: bool,
    /// Counts what makes styles stale: a computed-style object's cached cascade is good while it
    /// holds (`StyleCache`).
    pub style_gen: u64,
    /// Form controls changed without a restyle (checkedness): repaint them.
    pub touched: Vec<NodeId>,
    /// Inside an event dispatch, `release` is deferred to its end.
    pub defer_release: bool,
    pub released: Vec<NodeId>,
    /// Template content fragments handed out, with their template: never released on their
    /// own (the template keeps its link to them), dropped with it.
    pub contents: HashMap<NodeId, NodeId>,
    /// Script elements JS created that have not run (`Dom::inserted_scripts`), and those that
    /// became ready to since the host last asked. Only while the host runs modules.
    #[cfg(feature = "js-modules")]
    pub scripts_new: Vec<NodeId>,
    #[cfg(feature = "js-modules")]
    pub scripts_ready: Vec<NodeId>,
    pub track_scripts: bool,
    /// Constructed stylesheets the host holds, and their charge (`DomFacade::sheet_replace`).
    #[cfg(feature = "shadow-dom")]
    pub sheets: Vec<SheetEntry>,
    #[cfg(feature = "shadow-dom")]
    pub sheet_bytes: usize,
    #[cfg(feature = "shadow-dom")]
    pub next_sheet: u64,
    /// What the engine's shadow styles hold beside the sheets: the cascade data of each
    /// distinct sheet list and the `:host-context()` registry (`cost::shadow_styles_cost`).
    /// Read from the engine at every sync, so it falls when roots go.
    #[cfg(feature = "shadow-dom")]
    pub shadow_styles: usize,
    /// The sheet lists the engine refused so far (logged once per page).
    #[cfg(feature = "shadow-dom")]
    pub cascade_refused: usize,
    /// Writes the facade refused on this page, for the log (see [`Refusals`]).
    pub refusals: std::cell::RefCell<Refusals>,
}

/// A constructed stylesheet the host holds: the facade's handle, the engine's id and what it
/// is charged. A released sheet stays here while a scope still adopts it.
#[cfg(feature = "shadow-dom")]
pub(crate) struct SheetEntry {
    pub handle: u64,
    pub id: blitz_dom::shadow::SheetId,
    pub charge: usize,
    pub released: bool,
}

/// Why a write was refused, one log line per kind per page.
#[derive(Clone, Copy)]
enum Refusal {
    Heap = 1,
    Slots = 2,
    Parse = 4,
    Length = 8,
    #[cfg(feature = "shadow-dom")]
    Styles = 16,
}

/// The refused writes' log lines, not yet taken by the core, and the kinds already logged.
#[derive(Default)]
pub(crate) struct Refusals {
    seen: u8,
    lines: Vec<crate::script::LogLine>,
    /// The kind of the last refusal, if it logged a line (`Dom::withdraw_refusal`).
    last: Option<u8>,
}

impl Refusals {
    /// The lines logged since the last take.
    pub fn take(&mut self) -> Vec<crate::script::LogLine> {
        self.last = None;
        std::mem::take(&mut self.lines)
    }
}

impl DomState {
    pub fn charge(&self) -> usize {
        let sheets = {
            #[cfg(feature = "shadow-dom")]
            {
                self.sheet_bytes + self.shadow_styles
            }
            #[cfg(not(feature = "shadow-dom"))]
            {
                0
            }
        };
        self.detached + 2 * self.written_connected + self.fresh + sheets
    }

    /// Forget the released sheets the engine freed (the last adopter let go of them): while a
    /// scope adopts a released sheet the engine keeps it, so its charge stays. The engine
    /// does not say which went, so the smallest charges go first (the total stays an upper
    /// bound).
    #[cfg(feature = "shadow-dom")]
    pub fn reconcile_sheets(&mut self, doc: &BaseDocument) {
        let live = doc.constructed_sheet_count();
        while self.sheets.len() > live {
            let Some(i) = (self.sheets.iter().enumerate())
                .filter(|(_, s)| s.released)
                .min_by_key(|(_, s)| s.charge)
                .map(|(i, _)| i)
            else {
                break;
            };
            let gone = self.sheets.swap_remove(i);
            self.sheet_bytes = self.sheet_bytes.saturating_sub(gone.charge);
        }
    }

    /// The room, with the page's terms as recounted since it was set.
    pub fn room(&self) -> usize {
        self.room
            .saturating_add(self.laid_at_call)
            .saturating_sub(self.laid)
    }

    /// Give the script engine what the charge leaves of the room. Called at every entry and
    /// after every change of the charge, before JS runs again.
    pub fn sync(&mut self) {
        self.changes += 1;
        self.meter
            .set_limit(self.room().saturating_sub(self.charge()));
    }

    /// What the page side leaves the scripts: their live bytes `used`, [`js_slack`], and two
    /// copies of the longest string that crossed the facade (`innerHTML +=` holds the old and
    /// the new string at once, before its write is checked).
    pub fn claim(&self, used: usize) -> usize {
        used + js_slack(used) + 2 * self.crossing.get()
    }

    fn crossed(&self, len: usize) {
        if len > self.crossing.get() {
            self.crossing.set(len.min(self.script_bytes));
        }
    }

    /// Whether `extra` more bytes of charge fit beside the scripts' claim.
    fn fits(&self, extra: usize) -> bool {
        self.charge() + extra + self.claim(self.meter.used()) <= self.room()
    }

    /// Recount the detached subtrees and the written bytes of connected nodes, forget the nodes
    /// inserted or freed since, and count the fresh nodes as laid out (the cut check that calls
    /// this counts them).
    pub fn recount(&mut self, doc: &BaseDocument) {
        self.roots.retain(|&id| {
            doc.get_node(id)
                .is_some_and(|n| n.parent.is_none() && !n.flags.is_in_document())
        });
        self.roots.sort_unstable_by_key(|id| id.as_u64());
        self.roots.dedup();
        self.detached = self.roots.iter().map(|&r| subtree_cost(doc, r)).sum();
        self.written.retain(|&id, _| doc.get_node(id).is_some());
        self.written_connected = self
            .written
            .iter()
            .filter(|(id, _)| doc.get_node(**id).is_some_and(|n| n.flags.is_in_document()))
            .map(|(_, b)| b)
            .sum();
        self.contents
            .retain(|&c, &mut t| doc.get_node(c).is_some() && doc.get_node(t).is_some());
        #[cfg(feature = "shadow-dom")]
        {
            self.reconcile_sheets(doc);
            self.shadow_styles = cost::shadow_styles_cost(doc);
        }
        self.fresh = 0;
    }

    /// Styles may be stale now (a write, a call's entry): the next computed-style read flushes and
    /// cached cascades go.
    pub fn invalidate_style(&mut self) {
        self.style_stale = true;
        self.style_gen += 1;
    }

    /// A write happened: the next frame restyles, and a computed-style read flushes first.
    pub fn touch(&mut self) {
        self.mutated = true;
        self.invalidate_style();
    }

    fn note_slot(&mut self, id: NodeId) {
        let slot = id.as_u64() as u32;
        self.top = self.top.max(slot);
        if slot > self.slab_top {
            let spare = cost::slab_spare(self.parsed + self.slab_extra, self.parsed);
            self.slab_extra += (slot - self.slab_top) as usize;
            self.slab_top = slot;
            // A buffer this grew: its spare slots count from now, not from the next recount.
            let grown = cost::slab_spare(self.parsed + self.slab_extra, self.parsed);
            self.laid += grown.saturating_sub(spare);
        }
    }

    /// The written bytes of a subtree.
    fn subtree_written(&self, doc: &BaseDocument, root: NodeId) -> usize {
        if self.written.is_empty() {
            return 0;
        }
        let mut ids = Vec::new();
        subtree_ids(doc, root, &mut ids);
        ids.iter().filter_map(|i| self.written.get(i)).sum()
    }
}

/// The highest slot of the document's slab in use.
pub(crate) fn slab_top(doc: &BaseDocument) -> u32 {
    doc.tree()
        .iter()
        .map(|(id, _)| id.as_u64() as u32)
        .max()
        .unwrap_or(0)
}

pub(crate) fn id_of(h: NodeHandle) -> NodeId {
    NodeId::from_u64(h.raw())
}

pub(crate) fn handle(id: NodeId) -> NodeHandle {
    NodeHandle::from_raw(id.as_u64())
}

const FRAGMENT: &str = "#document-fragment";

/// Push what a ledger walk visits below `node`: its light children and, with Shadow DOM, its
/// shadow root, so every node is visited once and a host's root goes with it.
pub(crate) fn push_children(doc: &BaseDocument, node: &Node, stack: &mut Vec<NodeId>) {
    stack.extend(node.children.iter().copied());
    if let Some(root) = shadow_root(doc, node) {
        stack.push(root);
    }
}

/// The shadow root of `node`, if it hosts one. Nodes without shadow state (every node of a
/// page without shadow roots) cost one branch: the ledger walks call this per node.
#[inline]
pub(crate) fn shadow_root(doc: &BaseDocument, node: &Node) -> Option<NodeId> {
    #[cfg(feature = "shadow-dom")]
    if node.shadow.is_some() {
        return doc.shadow_root_of(node.id);
    }
    let _ = (doc, node);
    None
}

/// The parent that tree-scoped walks follow (forms, labels, radio groups): none at a shadow
/// root, which ends its tree.
pub(crate) fn light_parent(node: &Node) -> Option<NodeId> {
    if node.is_shadow_root() {
        None
    } else {
        node.parent
    }
}

/// The parent on the event path and in paint (the composed tree): a slotted node's slot, a
/// shadow root's host, else the parent. Roots stay on the path.
pub(crate) fn composed_parent(doc: &BaseDocument, id: NodeId) -> Option<NodeId> {
    let parent = doc.get_node(id)?.parent;
    #[cfg(feature = "shadow-dom")]
    return doc.composed_parent(id).or(parent);
    #[cfg(not(feature = "shadow-dom"))]
    parent
}

/// The shadow root whose tree holds `id`, `None` in the document's tree.
pub(crate) fn scope_of(doc: &BaseDocument, id: NodeId) -> Option<NodeId> {
    #[cfg(feature = "shadow-dom")]
    return doc.containing_shadow_root(id);
    #[cfg(not(feature = "shadow-dom"))]
    {
        let _ = (doc, id);
        None
    }
}

/// The element with id `name` in the tree `scope` names (a shadow root, or the document).
pub(crate) fn element_in(doc: &BaseDocument, scope: Option<NodeId>, name: &str) -> Option<NodeId> {
    #[cfg(feature = "shadow-dom")]
    if let Some(root) = scope {
        return doc.get_element_by_id_in(root, name);
    }
    let _ = scope;
    document_element_by_id(doc, name)
}

/// The document's element with id `name`: the fork's id map also lists ids inside shadow
/// trees (it answers with the only one), which the document does not see.
pub(crate) fn document_element_by_id(doc: &BaseDocument, name: &str) -> Option<NodeId> {
    doc.get_element_by_id(name)
        .filter(|&id| scope_of(doc, id).is_none())
}

/// Charge of a subtree: each node at `cost::detached_cost`.
fn subtree_cost(doc: &BaseDocument, root: NodeId) -> usize {
    let mut total = 0;
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        total += cost::detached_cost(node);
        push_children(doc, node, &mut stack);
    }
    total
}

/// What scripts may write on a node that the layout bound does not count: its attributes and
/// comment text.
fn written_of(node: &Node) -> usize {
    attr_bytes(node) + cost::comment_bytes(node)
}

pub(crate) fn attr_bytes(node: &Node) -> usize {
    node.attrs().map_or(0, |a| {
        a.iter().map(|a| a.name.local.len() + a.value.len()).sum()
    })
}

fn subtree_ids(doc: &BaseDocument, root: NodeId, out: &mut Vec<NodeId>) {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        out.push(id);
        push_children(doc, node, &mut stack);
    }
}

fn qual(name: &str) -> QualName {
    QualName::new(None, ns!(), LocalName::from(name))
}

fn html_name(tag: &str) -> QualName {
    QualName::new(None, ns!(html), LocalName::from(tag.to_ascii_lowercase()))
}

fn kind_of(node: &Node) -> Option<NodeKind> {
    Some(match &node.data {
        NodeData::Document(_) => NodeKind::Document,
        // A shadow root is a document fragment of the DOM.
        NodeData::Element(_) if node.is_shadow_root() => NodeKind::Fragment,
        NodeData::Element(e) if &*e.name.local == FRAGMENT => NodeKind::Fragment,
        NodeData::Element(_) => NodeKind::Element,
        NodeData::Text(_) => NodeKind::Text,
        NodeData::Comment { .. } => NodeKind::Comment,
        _ => return None,
    })
}

/// The facade over one document, for one host call.
/// Most nodes one `innerHTML` or fragment parse may make, counted as `<` in the input (each
/// opens at most one element, and text nodes lie between them).
const PARSE_NODES: usize = 10_000;
/// Deepest nesting a parse may make, estimated from the input: Blitz walks subtrees
/// recursively (cloning, dropping, adding to the document), on the DOM thread's stack.
const PARSE_DEPTH: usize = 256;

/// Elements that have no end tag, or whose end tag is implied by the next one of their kind:
/// they do not deepen the tree on their own.
const FLAT: [&str; 26] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr", "p", "li", "dt", "dd", "tr", "td", "th", "option", "optgroup", "tbody",
    "thead", "tfoot",
];

/// An upper bound on the nodes `html` parses to (2 per `<`, plus one), and the nesting depth
/// its tags open, counting end tags and self-closing tags.
fn parse_bounds(html: &str) -> (usize, usize) {
    let b = html.as_bytes();
    let (mut lt, mut depth, mut max) = (0usize, 0usize, 0usize);
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        lt += 1;
        let end = b[i..]
            .iter()
            .position(|&c| c == b'>')
            .map_or(b.len(), |e| i + e);
        let tag = &b[i + 1..end.min(b.len())];
        if let Some(name) = tag.strip_prefix(b"/") {
            if !name.is_empty() {
                depth = depth.saturating_sub(1);
            }
        } else if tag.first().is_some_and(u8::is_ascii_alphabetic) {
            let name: String = tag
                .iter()
                .take_while(|c| c.is_ascii_alphanumeric() || **c == b'-')
                .map(|&c| c.to_ascii_lowercase() as char)
                .collect();
            if !tag.ends_with(b"/") && !FLAT.contains(&name.as_str()) {
                depth += 1;
                max = max.max(depth);
            }
        }
        i = end + 1;
    }
    (2 * lt + 1, max)
}

pub(crate) struct DomFacade<'a> {
    pub doc: &'a mut BaseDocument,
    pub st: &'a mut DomState,
    /// Blitz's queue of subresource loads, for the ones a parse of detached content queues.
    pub loads: &'a crate::engine::Queue,
}

impl DomFacade<'_> {
    fn node(&self, h: NodeHandle) -> Option<&Node> {
        let node = self.doc.get_node(id_of(h))?;
        kind_of(node).map(|_| node)
    }

    /// Restyle if styles may be stale, as the engine does before a layout (`Engine::resolve`) and
    /// with its guards. Layout is not run, and the damage of the restyle stays on the nodes for
    /// the next frame: Stylo adds the damage of each restyle to what is there.
    fn flush_style(&mut self) {
        if !self.st.style_stale
            || self.doc.has_pending_critical_resources()
            || self.doc.root_node().first_element_child().is_none()
        {
            return;
        }
        self.st.style_stale = false;
        let now = self.st.now_ms as f64 / 1000.0;
        timed(phase::Phase::Style, || self.doc.resolve_stylist(now));
    }

    /// An element: a shadow root is a fragment, not an element.
    fn element(&self, h: NodeHandle) -> Option<&Node> {
        self.node(h)
            .filter(|n| n.is_element() && !n.is_shadow_root())
    }

    fn connected(&self, id: NodeId) -> bool {
        self.doc
            .get_node(id)
            .is_some_and(|n| n.flags.is_in_document())
    }

    /// Fail unless `extra` more bytes of charge fit beside the live JS bytes and their slack;
    /// recount the page first if they do not.
    fn room_for(&mut self, extra: usize) -> Result<(), DomError> {
        self.room_for_in_tree(extra, false).map(|_| ())
    }

    /// `room_for` for `extra` bytes of nodes already in the tree (`in_tree`): a recount counts
    /// them itself, and then only it has to fit. Returns whether a recount counted them.
    fn room_for_in_tree(&mut self, extra: usize, in_tree: bool) -> Result<bool, DomError> {
        if self.st.fits(extra) {
            return Ok(false);
        }
        let recounted = self.settle_with(if in_tree { extra } else { 0 });
        if in_tree && recounted && self.st.fits(0) {
            Ok(true)
        } else if self.st.fits(extra) {
            Ok(false)
        } else {
            #[allow(unused_mut)]
            let mut detail = format!(
                "page heap exhausted: {extra} B more needed, charge {} B, JS live {} B, room {} B",
                self.st.charge(),
                self.st.meter.used(),
                self.st.room()
            );
            // The claim's terms, for measurement tools.
            #[cfg(feature = "alloc-tag")]
            detail.push_str(&format!(
                " (laid {} B, detached {} B, written {} B, fresh {} B, slack {} B, crossing {} B)",
                self.st.laid,
                self.st.detached,
                self.st.written_connected,
                self.st.fresh,
                js_slack(self.st.meter.used()),
                self.st.crossing.get()
            ));
            Err(self.refuse(Refusal::Heap, detail))
        }
    }

    /// `room_for` for a create of up to `nodes` nodes and `extra` bytes: the slots they would
    /// take past the free ones count against `Limits::dom_nodes`, and a slab buffer they would
    /// grow needs room for the new buffer (allocated while the old one is still alive).
    fn room_for_nodes(&mut self, nodes: usize, extra: usize) -> Result<(), DomError> {
        let top = self.st.top as usize;
        let vacant = top.saturating_sub(self.doc.tree().len());
        let new = nodes.saturating_sub(vacant);
        if new == 0 {
            return self.room_for(extra);
        }
        if top + new > self.st.dom_nodes {
            return Err(self.refuse(
                Refusal::Slots,
                format!(
                    "node slots exhausted: {top} in use, {new} more needed, cap {}",
                    self.st.dom_nodes
                ),
            ));
        }
        // Slot 0 is the slab's sentinel.
        let len = top + 1;
        let growth = if len + new > cost::slab_capacity(len) {
            cost::slab_capacity(len + new) * cost::SLOT
        } else {
            0
        };
        self.room_for(extra + growth)
    }

    /// Recount the charge and the page's terms from the tree, if they changed since the last
    /// recount: what `fresh` and the ledger kept of nodes that left the page goes. Only ever
    /// lowers the total (the running count is an upper bound, and lowering the page's terms
    /// under JS bytes already taken would pass the budget).
    /// Returns whether the recount was taken.
    pub(crate) fn settle(&mut self) -> bool {
        self.settle_with(0)
    }

    /// `settle`, where the tree holds `pending` bytes of charge more than the running count
    /// (nodes just parsed in, about to be charged): a recount up to that much higher is taken.
    fn settle_with(&mut self, pending: usize) -> bool {
        if self.st.settled_at == self.st.changes {
            return false;
        }
        self.recount_with(pending)
    }

    /// The recount before a keystroke is refused: typing changes no script count, so it is taken
    /// whatever `changes` says, with the `typed` bytes the bound held for it (the recount now
    /// counts the field's text). Returns whether it was taken.
    pub(crate) fn settle_typed(&mut self, typed: usize) -> bool {
        self.recount_with(typed)
    }

    fn recount_with(&mut self, pending: usize) -> bool {
        if self.st.room == usize::MAX {
            return false;
        }
        let st = &mut *self.st;
        let before = (
            st.detached,
            st.written_connected,
            st.fresh,
            st.laid,
            st.laid_glyphs,
        );
        let total = st.charge() + st.laid;
        st.recount(self.doc);
        let (laid, glyphs) = cost::settled_cost(self.doc, &mut st.bound);
        st.laid = laid + cost::slab_cost(st.parsed + st.slab_extra, st.parsed, self.doc);
        st.laid_glyphs = glyphs;
        let taken = st.charge() + st.laid <= total.saturating_add(pending);
        if !taken {
            (
                st.detached,
                st.written_connected,
                st.fresh,
                st.laid,
                st.laid_glyphs,
            ) = before;
        }
        st.sync();
        st.settled_at = st.changes;
        taken
    }

    /// `DomState::sync`, recounting first when the JS limit would fall below what the scripts
    /// hold and their slack.
    fn sync(&mut self) {
        #[cfg(feature = "shadow-dom")]
        self.sync_shadow_styles();
        self.st.sync();
        if self.st.meter.limit() < self.st.claim(self.st.meter.used()) {
            self.settle();
        }
    }

    /// Log a refused write, the first of its kind on this page, and give the error.
    fn refuse(&self, kind: Refusal, detail: String) -> DomError {
        let mut r = self.st.refusals.borrow_mut();
        r.last = None;
        if r.seen & kind as u8 == 0 {
            r.seen |= kind as u8;
            r.last = Some(kind as u8);
            r.lines.push(crate::script::LogLine::new(
                crate::script::LogLevel::Warn,
                format!("script write refused, {detail}"),
            ));
        }
        DomError::HeapExhausted
    }

    /// A refusal that logs nothing: a retry that then succeeds must not withdraw an earlier
    /// refusal's line.
    #[cfg(feature = "shadow-dom")]
    fn exhausted(&self) -> DomError {
        self.st.refusals.borrow_mut().last = None;
        DomError::HeapExhausted
    }

    fn parse_refused(&self, nodes: usize, depth: usize) -> DomError {
        self.refuse(
            Refusal::Parse,
            format!(
                "HTML of {nodes} nodes, depth {depth} over the bounds {PARSE_NODES} and {PARSE_DEPTH}"
            ),
        )
    }

    fn check_len(&self, s: &str) -> Result<(), DomError> {
        self.st.crossed(s.len());
        if s.len() > self.st.script_bytes {
            Err(self.refuse(
                Refusal::Length,
                format!(
                    "string of {} B over the {} B script limit",
                    s.len(),
                    self.st.script_bytes
                ),
            ))
        } else {
            Ok(())
        }
    }

    /// A node the facade made: charge it as detached, note its slots, and count its
    /// attributes and comment text as written by the script.
    fn created(&mut self, id: NodeId) {
        let mut ids = Vec::new();
        subtree_ids(self.doc, id, &mut ids);
        for &i in &ids {
            self.st.note_slot(i);
            if let Some(n) = self.doc.get_node(i) {
                let w = written_of(n);
                if w > 0 {
                    self.st.written.insert(i, w);
                }
            }
        }
        self.st.detached += subtree_cost(self.doc, id);
        self.st.roots.push(id);
        self.st.touch();
        self.sync();
    }

    /// Move a subtree's charge for leaving or joining the document. `cost` and `written` were
    /// measured before the move. Joining is charge-neutral: what was detached becomes fresh
    /// (laid out at the next cut check) and written.
    fn moved(&mut self, id: NodeId, was_connected: bool, cost: usize, written: usize) {
        let now = self.connected(id);
        match (was_connected, now) {
            (false, true) => {
                self.st.detached = self.st.detached.saturating_sub(cost);
                self.st.fresh += cost.saturating_sub(2 * written);
                self.st.written_connected += written;
            }
            (true, false) => {
                self.st.detached += cost;
                self.st.written_connected = self.st.written_connected.saturating_sub(written);
                self.st.roots.push(id);
            }
            _ => {}
        }
        self.sync();
    }

    /// Measure a subtree before a move.
    fn measure(&self, id: NodeId) -> (bool, usize, usize) {
        (
            self.connected(id),
            subtree_cost(self.doc, id),
            self.st.subtree_written(self.doc, id),
        )
    }

    /// Detach `id` from its parent, moving its charge.
    fn detach_id(&mut self, id: NodeId) {
        let Some(node) = self.doc.get_node(id) else {
            return;
        };
        if node.parent.is_none() || node.is_shadow_root() {
            return;
        }
        let (was, cost, written) = self.measure(id);
        // Text on both sides becomes adjacent: the next check charges the second.
        let gap = self.gap_unit(id);
        if let Some(p) = node.parent.filter(|_| self.connected(id)) {
            self.st.bound.remove(self.doc, p, id);
        }
        self.doc.mutate().remove_node(id);
        self.st.fresh += gap;
        // `moved` adds it when it was connected.
        if !was {
            self.st.roots.push(id);
        }
        self.moved(id, was, cost, written);
        self.st.touch();
    }

    /// The units (`cost::text_units`) that inserting `moving` (with whether each was connected)
    /// into connected `pid` before `before` adds.
    fn join_units(
        &self,
        pid: NodeId,
        before: Option<NodeId>,
        moving: &[(NodeId, bool, usize, usize)],
    ) -> usize {
        let Some(p) = self.doc.get_node(pid) else {
            return 0;
        };
        let is_moving = |c: &NodeId| moving.iter().any(|m| m.0 == *c);
        let at = before.and_then(|b| p.children.iter().position(|&c| c == b));
        let text_of = |id: NodeId| self.doc.get_node(id).and_then(|n| n.text_data());
        // Comments and elements not shown do not part text.
        let is_comment = |id: NodeId| {
            (self.doc.get_node(id)).is_some_and(|n| {
                matches!(n.data, NodeData::Comment { .. }) || (n.is_element() && cost::not_shown(n))
            })
        };
        // Whether text precedes the insertion point (the moving nodes leave their places).
        let mut after_text = p.children[..at.unwrap_or(p.children.len())]
            .iter()
            .rev()
            .filter(|c| !is_moving(c) && !is_comment(**c))
            .map(|&c| text_of(c).is_some())
            .next()
            .unwrap_or(false);
        let mut units = 0;
        let mut element = false;
        for &(c, was, _, _) in moving {
            if let Some(t) = text_of(c) {
                if after_text {
                    units += cost::script_text_unit(&t.content);
                }
                after_text = true;
                // Its anonymous block.
                if !cost::is_ws(&t.content) {
                    units += cost::anon_bound(self.doc, pid, true);
                }
            } else if !is_comment(c) {
                after_text = false;
                element = true;
            }
            units += if was {
                self.gap_unit(c)
            } else {
                cost::text_units(self.doc, c) + cost::fresh_anon(self.doc, c)
            };
        }
        // An element that may be block-level wraps the runs of inline content beside it.
        if element {
            units += cost::anon_bound(self.doc, pid, false);
        }
        // The first node after the insertion point that is not a comment.
        let next = at.and_then(|i| {
            p.children[i..]
                .iter()
                .find(|c| !is_moving(c) && !is_comment(**c))
                .copied()
        });
        if after_text && let Some(t) = next.and_then(text_of) {
            units += cost::script_text_unit(&t.content);
        }
        units
    }

    /// The bound (`cost::WriteBound`) on what the text of the nodes in `moving` adds once they
    /// join connected `pid` before `before`. Each is taken between the siblings it will have:
    /// a fragment's text nodes join each other's runs. Connected text that moves leaves its
    /// block first, and its weight is counted already.
    fn join_text(
        &mut self,
        pid: NodeId,
        before: Option<NodeId>,
        moving: &[(NodeId, bool, usize, usize)],
    ) -> usize {
        let doc: &BaseDocument = self.doc;
        let Some(p) = doc.get_node(pid) else {
            return 0;
        };
        // Moving nodes that are children of `pid` already (a reorder) leave their places.
        let inside: Vec<NodeId> = (moving.iter())
            .filter(|m| m.1 && doc.get_node(m.0).and_then(|n| n.parent) == Some(pid))
            .map(|m| m.0)
            .collect();
        let stays = |c: &&NodeId| !inside.contains(c);
        let at = before
            .and_then(|b| p.children.iter().position(|&c| c == b))
            .unwrap_or(p.children.len());
        let (left, right) = p.children.split_at(at);
        let ids: Vec<NodeId> = moving.iter().map(|m| m.0).collect();
        let mut total = 0;
        for (i, &(c, was, _, _)) in moving.iter().enumerate() {
            if was && let Some(from) = doc.get_node(c).and_then(|n| n.parent) {
                self.st.bound.remove(doc, from, c);
            }
            let text = doc.get_node(c).and_then(|n| n.text_data());
            total += match text {
                Some(t) => {
                    let l = ids[..i].iter().rev().chain(left.iter().rev().filter(stays));
                    let r = ids[i + 1..].iter().chain(right.iter().filter(stays));
                    self.st.bound.text(doc, pid, l, r, c, &t.content, was)
                }
                None => self.st.bound.subtree(doc, pid, c, was),
            };
        }
        total
    }

    /// The text of the nearest sibling of `id` that is not a comment, before or after it, if
    /// that sibling is a text node.
    fn sibling_text(&self, id: NodeId, after: bool) -> Option<&str> {
        let parent = self.doc.get_node(self.doc.get_node(id)?.parent?)?;
        let i = parent.children.iter().position(|&c| c == id)?;
        let mut sides = if after {
            Box::new(parent.children[i + 1..].iter()) as Box<dyn Iterator<Item = &NodeId>>
        } else {
            Box::new(parent.children[..i].iter().rev())
        };
        sides
            .find_map(|&c| {
                let n = self.doc.get_node(c)?;
                let quiet = matches!(n.data, NodeData::Comment { .. })
                    || (n.is_element() && cost::not_shown(n));
                (!quiet).then_some(n)
            })?
            .text_data()
            .map(|t| t.content.as_str())
    }

    /// What taking connected `id` out of its parent adds at the next check: the unit of a text
    /// node after it, once a text node before it makes them adjacent (`cost::text_units`).
    fn gap_unit(&self, id: NodeId) -> usize {
        if !self.connected(id) || self.sibling_text(id, false).is_none() {
            return 0;
        }
        self.sibling_text(id, true)
            .map_or(0, cost::script_text_unit)
    }

    /// A script element JS created becomes ready to run once it is connected and has a `src`
    /// or text (HTML's "prepare the script element"), once.
    #[cfg(feature = "js-modules")]
    fn script_may_run(&mut self, id: NodeId) {
        let Some(i) = self.st.scripts_new.iter().position(|&s| s == id) else {
            return;
        };
        let Some(n) = self.doc.get_node(id).filter(|n| n.flags.is_in_document()) else {
            return;
        };
        let src = n
            .element_data()
            .and_then(|e| e.attr(local_name!("src")))
            .is_some_and(|s| !s.is_empty());
        if src || !n.text_content().is_empty() {
            self.st.scripts_new.swap_remove(i);
            self.st.scripts_ready.push(id);
        }
    }

    /// The bound (`cost::WriteBound::field`) on what setting attribute `name` of connected
    /// element `id` to `value` makes its text field lay out: Blitz lays a field's `value` out
    /// as it is set, inside the script's call; the placeholder and a `type` that makes a text
    /// field are laid out after the next check.
    /// `value` is `None` for a removal (which a `type` makes a text field too).
    fn field_bound(&mut self, id: NodeId, name: &str, value: Option<&str>) -> usize {
        let Some(node) = self.doc.get_node(id) else {
            return 0;
        };
        let Some(e) = node.element_data() else {
            return 0;
        };
        let field = cost::is_editor(node);
        let bound = &mut self.st.bound;
        match name {
            "value" if field => {
                let (old, _, multiline) = cost::editor_texts(node);
                // A textarea shows its text until its editor exists; then `value` is its text.
                if multiline && e.text_input_data().is_none() {
                    return 0;
                }
                let value = value.unwrap_or("");
                bound.field(self.doc, id, value, (old.len(), value.len()), false)
            }
            "placeholder" if field => {
                let old = e.attr(local_name!("placeholder")).map_or(0, str::len);
                let value = value.unwrap_or("");
                bound.field(self.doc, id, value, (old, value.len()), true)
            }
            "type"
                if !field && e.name.local == local_name!("input") && cost::is_text_type(value) =>
            {
                let (v, p, _) = cost::editor_texts(node);
                bound.field(self.doc, id, &v, (0, v.len()), false)
                    + bound.field(self.doc, id, p, (0, p.len()), true)
            }
            _ => 0,
        }
    }

    /// Charge `new` written bytes of a node in place of `old`: room-checked when they grow.
    fn charge_written(&mut self, id: NodeId, old: usize, new: usize) -> Result<(), DomError> {
        if new > old {
            self.room_for(2 * (new - old))?;
        }
        let connected = self.connected(id);
        let w = self.st.written.entry(id).or_default();
        let before = *w;
        *w = (*w + new).saturating_sub(old);
        let after = *w;
        if connected {
            self.st.written_connected = (self.st.written_connected + after).saturating_sub(before);
        } else {
            self.st.detached = (self.st.detached + 2 * new).saturating_sub(2 * old);
        }
        self.sync();
        Ok(())
    }

    fn is_ancestor_or_self(&self, a: NodeId, mut n: NodeId) -> bool {
        loop {
            if n == a {
                return true;
            }
            match self.doc.get_node(n).and_then(|n| n.parent) {
                Some(p) => n = p,
                None => return false,
            }
        }
    }

    /// Parse `html` as children of `id` (in its context), charging what it made. The input is
    /// bounded first (nodes, depth, their charge); a charge over the room after the parse
    /// drops the new children again. A parse into detached content loads nothing.
    fn parse_into(&mut self, id: NodeId, html: &str) -> Result<(), DomError> {
        let (nodes, depth) = parse_bounds(html);
        if nodes > PARSE_NODES || depth > PARSE_DEPTH {
            return Err(self.parse_refused(nodes, depth));
        }
        self.room_for_nodes(nodes, nodes * cost::detached_unit() + 2 * html.len())?;
        let detached = !self.connected(id);
        let queued = lock(self.loads).len();
        let before = self.doc.get_node(id).map_or(0, |n| n.children.len());
        {
            let mut m = self.doc.mutate();
            blitz_html::DocumentHtmlParser::parse_inner_html_into_mutator(&mut m, id, html);
        }
        if detached {
            // Blitz parses a fragment under the document, so it queued the loads of what it
            // parsed; detached nodes load nothing (their handlers end in an error).
            let loads: Vec<_> = lock(self.loads).drain(queued..).collect();
            for (request, handler) in loads {
                handler.error(request.url.to_string(), "detached".into());
            }
        }
        let new: Vec<NodeId> = self
            .doc
            .get_node(id)
            .map(|n| n.children[before..].to_vec())
            .unwrap_or_default();
        let mut ids = Vec::new();
        for &c in &new {
            subtree_ids(self.doc, c, &mut ids);
        }
        for &i in &ids {
            self.st.note_slot(i);
        }
        let cost: usize = new.iter().map(|&c| subtree_cost(self.doc, c)).sum();
        // Connected, parsed text is not adjacent to parsed text, but may be to text around it,
        // and its layout (and its anonymous blocks) is bounded until the next check.
        let laid = if detached {
            0
        } else {
            let mut anon = 0;
            let mut element = false;
            for &c in &new {
                match self.doc.get_node(c) {
                    Some(n) if n.text_data().is_some_and(|t| !cost::is_ws(&t.content)) => {
                        anon += cost::anon_bound(self.doc, id, true);
                    }
                    Some(n) if n.is_element() => {
                        element = true;
                        anon += cost::fresh_anon(self.doc, c);
                    }
                    _ => {}
                }
            }
            if element {
                anon += cost::anon_bound(self.doc, id, false);
            }
            anon + cost::text_units(self.doc, id) + self.st.bound.subtree(self.doc, id, id, false)
        };
        // A recount on the way counts the new nodes in the tree (or under a detached root).
        let Ok(counted) = self.room_for_in_tree(cost + laid, true) else {
            self.st.bound.forget();
            let mut m = self.doc.mutate();
            for c in new {
                m.remove_and_drop_node(c);
            }
            return Err(DomError::HeapExhausted);
        };
        let mut written = 0;
        for &i in &ids {
            if let Some(n) = self.doc.get_node(i) {
                let w = written_of(n);
                if w > 0 {
                    self.st.written.insert(i, w);
                    written += w;
                }
            }
        }
        if counted {
            // Connected nodes' written bytes are charged apart; the recount ran before their
            // entries were made.
            if !detached {
                self.st.written_connected += written;
            }
        } else if detached {
            self.st.detached += cost;
        } else {
            self.st.fresh += cost.saturating_sub(2 * written) + laid;
            self.st.written_connected += written;
        }
        self.st.touch();
        self.sync();
        Ok(())
    }

    /// Give each template in a fresh copy its own content, a copy of the original's (a deep
    /// clone copies the link, not the content).
    fn own_contents(&mut self, root: NodeId) {
        let mut ids = Vec::new();
        subtree_ids(self.doc, root, &mut ids);
        for id in ids {
            let Some(shared) = self
                .doc
                .get_node(id)
                .and_then(Node::element_data)
                .and_then(|e| e.template_contents)
            else {
                continue;
            };
            let copy = self.doc.mutate().deep_clone_node(shared);
            self.created(copy);
            self.st.contents.insert(copy, id);
            self.own_contents(copy);
            if let Some(e) = self.doc.get_node_mut(id).and_then(|n| n.element_data_mut()) {
                e.template_contents = Some(copy);
            }
        }
    }

    fn selector<T>(&self, r: Result<T, impl std::fmt::Debug>, sel: &str) -> Result<T, DomError> {
        r.map_err(|_| DomError::Syntax(sel.to_owned()))
    }

    fn style_block<R>(
        &self,
        h: NodeHandle,
        f: impl FnOnce(&style::properties::PropertyDeclarationBlock) -> R,
    ) -> Option<R> {
        let el = self.element(h)?.element_data()?;
        let block = el.style_attribute.as_ref()?;
        let guard = self.doc.guard().read();
        Some(f(block.read_with(&guard)))
    }

    /// Mark the radio buttons of `id`'s group other than `id` unchecked.
    fn uncheck_group(&mut self, id: NodeId) {
        let radio = |node: &Node| {
            let el = node.element_data()?;
            (el.name.local == local_name!("input") && el.attr(local_name!("type")) == Some("radio"))
                .then(|| el.attr(local_name!("name")).map(str::to_owned))
                .flatten()
        };
        let Some(group) = self.doc.get_node(id).and_then(radio) else {
            return;
        };
        // A group lives in one tree: a shadow root's own, or the document's.
        let scope = scope_of(self.doc, id);
        let peers: Vec<NodeId> = self
            .doc
            .tree()
            .iter()
            .filter(|(i, n)| *i != id && radio(n).is_some_and(|g| g == group))
            .map(|(i, _)| i)
            .filter(|&i| scope_of(self.doc, i) == scope)
            .collect();
        for p in peers {
            if let Some(c) = self
                .doc
                .get_node_mut(p)
                .and_then(|n| n.element_data_mut())
                .and_then(|e| e.checkbox_input_checked_mut())
                && *c
            {
                *c = false;
                self.st.touched.push(p);
            }
        }
    }
}

impl Dom for DomFacade<'_> {
    fn document(&self) -> NodeHandle {
        handle(self.doc.root_node().id)
    }

    fn document_element(&self) -> Option<NodeHandle> {
        self.doc
            .root_node()
            .children
            .iter()
            .copied()
            .find(|&c| self.doc.get_node(c).is_some_and(Node::is_element))
            .map(handle)
    }

    fn head(&self) -> Option<NodeHandle> {
        let html = id_of(self.document_element()?);
        self.child_named(html, "head")
    }

    fn body(&self) -> Option<NodeHandle> {
        let html = id_of(self.document_element()?);
        self.child_named(html, "body")
    }

    fn kind(&self, node: NodeHandle) -> Option<NodeKind> {
        self.node(node).and_then(kind_of)
    }

    fn tag(&self, node: NodeHandle) -> Option<String> {
        let el = self.element(node)?.element_data()?;
        (&*el.name.local != FRAGMENT).then(|| el.name.local.to_string())
    }

    fn parent(&self, node: NodeHandle) -> Option<NodeHandle> {
        light_parent(self.node(node)?).map(handle)
    }

    fn children(&self, node: NodeHandle) -> Vec<NodeHandle> {
        self.node(node).map_or(Vec::new(), |n| {
            n.children
                .iter()
                .filter(|&&c| self.doc.get_node(c).and_then(kind_of).is_some())
                .map(|&c| handle(c))
                .collect()
        })
    }

    fn first_child(&self, node: NodeHandle) -> Option<NodeHandle> {
        self.children(node).first().copied()
    }

    fn last_child(&self, node: NodeHandle) -> Option<NodeHandle> {
        self.children(node).last().copied()
    }

    fn next_sibling(&self, node: NodeHandle) -> Option<NodeHandle> {
        let parent = self.parent(node)?;
        let kids = self.children(parent);
        let at = kids.iter().position(|&k| k == node)?;
        kids.get(at + 1).copied()
    }

    fn previous_sibling(&self, node: NodeHandle) -> Option<NodeHandle> {
        let parent = self.parent(node)?;
        let kids = self.children(parent);
        let at = kids.iter().position(|&k| k == node)?;
        at.checked_sub(1).map(|i| kids[i])
    }

    fn text(&self, node: NodeHandle) -> String {
        let Some(n) = self.node(node) else {
            return String::new();
        };
        let s = match &n.data {
            NodeData::Text(t) => t.content.clone(),
            NodeData::Comment { contents } => contents.clone(),
            _ => n.text_content(),
        };
        self.st.crossed(s.len());
        s
    }

    fn is_connected(&self, node: NodeHandle) -> bool {
        self.node(node).is_some_and(|n| n.flags.is_in_document())
    }

    fn exists(&self, node: NodeHandle) -> bool {
        self.node(node).is_some()
    }

    fn element_by_id(&self, id: &str) -> Option<NodeHandle> {
        document_element_by_id(self.doc, id).map(handle)
    }

    fn template_content(&mut self, node: NodeHandle) -> Option<NodeHandle> {
        let el = self.element(node)?.element_data()?;
        if el.name.local != local_name!("template") {
            return None;
        }
        let id = id_of(node);
        let existing = el.template_contents;
        // The content is detached: charge and root it once, made here or by the parse.
        let content = self.doc.mutate().template_contents(id);
        if !self.st.contents.contains_key(&content) {
            if existing.is_none() {
                self.created(content);
            } else {
                self.st.detached += subtree_cost(self.doc, content);
                self.st.roots.push(content);
                self.sync();
            }
            self.st.contents.insert(content, id);
        }
        Some(handle(content))
    }

    fn chosen_image(&self, node: NodeHandle) -> Option<String> {
        self.element(node)?;
        self.doc.current_image_src(id_of(node)).map(str::to_owned)
    }

    fn attr(&self, node: NodeHandle, name: &str) -> Option<String> {
        let el = self.element(node)?.element_data()?;
        el.attr(LocalName::from(name)).map(str::to_owned)
    }

    fn attrs(&self, node: NodeHandle) -> Vec<(String, String)> {
        self.element(node)
            .and_then(Node::attrs)
            .map_or(Vec::new(), |a| {
                a.iter()
                    .map(|a| (a.name.local.to_string(), a.value.clone()))
                    .collect()
            })
    }

    fn set_attr(&mut self, node: NodeHandle, name: &str, value: &str) -> Result<(), DomError> {
        self.check_len(value)?;
        if self.element(node).is_none() || name.is_empty() {
            return Ok(());
        }
        let id = id_of(node);
        let old = self.attr(node, name).map(|v| v.len() + name.len());
        // A new attribute on a detached element may grow its attribute vector, which its
        // charge holds (`cost::detached_cost`); laid-out elements' weights include theirs.
        let growth = match old {
            None if !self.connected(id) => self.node(node).map_or(0, cost::attr_growth),
            _ => 0,
        };
        // A text field lays out its value at once, and its placeholder (`field_bound`).
        let laid = if self.connected(id) {
            self.field_bound(id, name, Some(value))
        } else {
            0
        };
        if growth + laid > 0 {
            if let Err(e) = self.room_for(growth + laid) {
                self.st.bound.forget();
                return Err(e);
            }
            self.st.detached += growth;
            self.st.fresh += laid;
            self.sync();
        }
        if let Err(e) = self.charge_written(id, old.unwrap_or(0), name.len() + value.len()) {
            self.st.detached = self.st.detached.saturating_sub(growth);
            self.st.fresh = self.st.fresh.saturating_sub(laid);
            self.st.bound.forget();
            self.sync();
            return Err(e);
        }
        self.doc.mutate().set_attribute(id, qual(name), value);
        self.st.touch();
        #[cfg(feature = "js-modules")]
        if name == "src" {
            self.script_may_run(id);
        }
        Ok(())
    }

    fn remove_attr(&mut self, node: NodeHandle, name: &str) {
        let Some(old) = self.attr(node, name) else {
            return;
        };
        let id = id_of(node);
        let _ = self.charge_written(id, old.len() + name.len(), 0);
        // Without a `type` an `input` is a text field: its editor lays out after the next
        // check, which counts it; until then the bound holds it (a removal is not refused).
        if self.connected(id) {
            let laid = self.field_bound(id, name, None);
            if laid > 0 {
                self.st.fresh += laid;
                self.sync();
            }
        }
        self.doc.mutate().clear_attribute(id, qual(name));
        self.st.touch();
    }

    fn create_element(&mut self, tag: &str) -> Result<NodeHandle, DomError> {
        self.check_len(tag)?;
        self.room_for_nodes(1, cost::detached_unit())?;
        let id = self.doc.mutate().create_element(html_name(tag), Vec::new());
        self.created(id);
        #[cfg(feature = "js-modules")]
        if self.st.track_scripts && tag.eq_ignore_ascii_case("script") {
            self.st.scripts_new.push(id);
        }
        Ok(handle(id))
    }

    fn create_text(&mut self, text: &str) -> Result<NodeHandle, DomError> {
        self.check_len(text)?;
        self.room_for_nodes(1, cost::detached_unit() + 2 * text.len())?;
        let id = self.doc.mutate().create_text_node(text);
        self.created(id);
        Ok(handle(id))
    }

    fn create_comment(&mut self, text: &str) -> Result<NodeHandle, DomError> {
        self.check_len(text)?;
        self.room_for_nodes(1, cost::detached_unit() + 2 * text.len())?;
        let id = self.doc.mutate().create_comment_node(text);
        self.created(id);
        Ok(handle(id))
    }

    fn create_fragment(&mut self) -> Result<NodeHandle, DomError> {
        self.create_element(FRAGMENT)
    }

    fn clone_node(&mut self, node: NodeHandle, deep: bool) -> Result<NodeHandle, DomError> {
        let Some(n) = self.node(node) else {
            return Err(DomError::NotFound);
        };
        if matches!(n.data, NodeData::Document(_)) || n.is_shadow_root() {
            return Err(DomError::Hierarchy);
        }
        let id = id_of(node);
        let (cost, nodes) = if deep {
            let mut ids = Vec::new();
            subtree_ids(self.doc, id, &mut ids);
            (subtree_cost(self.doc, id), ids.len())
        } else {
            (cost::detached_cost(n), 1)
        };
        self.room_for_nodes(nodes, cost)?;
        let n = self.doc.get_node(id).expect("checked above");
        let new = match (&n.data, deep) {
            (_, true) => self.doc.mutate().deep_clone_node(id),
            (NodeData::Element(e), false) => {
                let (name, attrs) = (e.name.clone(), e.attrs().to_vec());
                self.doc.mutate().create_element(name, attrs)
            }
            (NodeData::Text(t), false) => {
                let text = t.content.clone();
                self.doc.mutate().create_text_node(&text)
            }
            (NodeData::Comment { contents }, false) => {
                let text = contents.clone();
                self.doc.mutate().create_comment_node(&text)
            }
            _ => return Err(DomError::Hierarchy),
        };
        // A deep clone copies the flags too; the clone is detached.
        let mut ids = Vec::new();
        subtree_ids(self.doc, new, &mut ids);
        for &i in &ids {
            if let Some(n) = self.doc.get_node_mut(i) {
                n.flags
                    .set(blitz_dom::node::NodeFlags::IS_IN_DOCUMENT, false);
            }
        }
        if let Some(n) = self.doc.get_node_mut(new) {
            n.parent = None;
        }
        self.created(new);
        if deep {
            self.own_contents(new);
        }
        Ok(handle(new))
    }

    fn parse_fragment(&mut self, html: &str) -> Result<NodeHandle, DomError> {
        self.check_len(html)?;
        let frag = self.create_fragment()?;
        let id = id_of(frag);
        if let Err(e) = self.parse_into(id, html) {
            self.doc.mutate().remove_and_drop_node(id);
            self.st.detached = self.st.detached.saturating_sub(cost::detached_unit());
            self.sync();
            return Err(e);
        }
        Ok(frag)
    }

    fn insert_before(
        &mut self,
        parent: NodeHandle,
        node: NodeHandle,
        before: Option<NodeHandle>,
    ) -> Result<(), DomError> {
        let (Some(p), Some(n)) = (self.node(parent), self.node(node)) else {
            return Err(DomError::NotFound);
        };
        let (pk, nk) = (kind_of(p), kind_of(n));
        if !matches!(
            pk,
            Some(NodeKind::Element | NodeKind::Document | NodeKind::Fragment)
        ) || nk == Some(NodeKind::Document)
            || n.is_shadow_root()
        {
            return Err(DomError::Hierarchy);
        }
        let (pid, nid) = (id_of(parent), id_of(node));
        if self.is_ancestor_or_self(nid, pid) {
            return Err(DomError::Hierarchy);
        }
        let before = match before {
            Some(b) if self.parent(b) != Some(parent) => return Err(DomError::NotFound),
            Some(b) if b == node => return Ok(()),
            b => b.map(id_of),
        };
        let moving: Vec<NodeId> = if nk == Some(NodeKind::Fragment) {
            n.children.to_vec()
        } else {
            vec![nid]
        };
        let measured: Vec<_> = moving
            .iter()
            .map(|&c| {
                let (was, cost, written) = self.measure(c);
                (c, was, cost, written)
            })
            .collect();
        // Text that joins the document next to text: each such node is its own run in the
        // layout (`cost::text_units`), charged as fresh until the next check counts it: a moved
        // text node with text before it, the text after the insertion point if text ends the
        // run, the subtrees' own adjacent text, and the text that becomes adjacent where a
        // connected node leaves.
        let units = if self.connected(pid) {
            self.join_units(pid, before, &measured) + self.join_text(pid, before, &measured)
        } else {
            0
        };
        // Joining the document charges what a node's written bytes add to its detached charge.
        if self.connected(pid) {
            let extra: usize = units
                + (measured.iter())
                    .filter(|m| !m.1)
                    .map(|&(_, _, cost, written)| (2 * written).saturating_sub(cost))
                    .sum::<usize>();
            if extra > 0
                && let Err(e) = self.room_for(extra)
            {
                self.st.bound.forget();
                return Err(e);
            }
        }
        {
            let mut m = self.doc.mutate();
            match before {
                Some(b) => m.insert_nodes_before(b, &moving),
                None => m.append_children(pid, &moving),
            }
        }
        self.st.fresh += units;
        for (c, was, cost, written) in measured {
            self.moved(c, was, cost, written);
        }
        #[cfg(feature = "js-modules")]
        if !self.st.scripts_new.is_empty() && self.connected(pid) {
            // Inserted scripts in the moved subtrees, or text put into a script.
            let mut ids = vec![pid];
            for &c in &moving {
                subtree_ids(self.doc, c, &mut ids);
            }
            for id in ids {
                self.script_may_run(id);
            }
        }
        self.st.touch();
        Ok(())
    }

    fn detach(&mut self, node: NodeHandle) {
        if self.node(node).is_some() {
            self.detach_id(id_of(node));
        }
    }

    fn set_text(&mut self, node: NodeHandle, text: &str) -> Result<(), DomError> {
        self.check_len(text)?;
        let Some(n) = self.node(node) else {
            return Ok(());
        };
        let id = id_of(node);
        match &n.data {
            NodeData::Text(t) => {
                let (old, new) = (t.content.len(), text.len());
                let connected = n.flags.is_in_document();
                // A text node after text is its own run (`cost::text_units`): whitespace and
                // content differ.
                let mut unit = if connected && self.sibling_text(id, false).is_some() {
                    cost::script_text_unit(text).saturating_sub(cost::script_text_unit(&t.content))
                } else {
                    0
                };
                // Text with content where there was none gets an anonymous block in some
                // containers.
                if connected
                    && cost::is_ws(&t.content)
                    && !cost::is_ws(text)
                    && let Some(p) = n.parent
                {
                    unit += cost::anon_bound(self.doc, p, true);
                }
                // And, until the next check counts it, a bound on what its layout will add.
                let grown = 2 * new.saturating_sub(old)
                    + unit
                    + if connected {
                        self.st.bound.rewrite(self.doc, id, text, old)
                    } else {
                        0
                    };
                if grown > 0
                    && let Err(e) = self.room_for(grown)
                {
                    self.st.bound.forget();
                    return Err(e);
                }
                // Connected text is counted by the next cut check; until then it is fresh.
                if connected {
                    self.st.fresh += grown;
                } else {
                    self.st.detached = (self.st.detached + 2 * new).saturating_sub(2 * old);
                }
                self.sync();
                self.doc.mutate().set_node_text(id, text);
            }
            NodeData::Comment { contents } => {
                let old = contents.len();
                self.charge_written(id, old, text.len())?;
                self.doc.mutate().set_node_text(id, text);
            }
            NodeData::Element(_) => {
                // All or nothing: the new text node is made and its charge found room for,
                // beside the children (alive until it is in), before they go.
                let kids: Vec<NodeId> = n.children.to_vec();
                let connected = n.flags.is_in_document();
                let t = match text.is_empty() {
                    true => None,
                    false => Some(id_of(self.create_text(text)?)),
                };
                // Its layout as the element's only child: no text beside it, an anonymous
                // block only in a flex or grid container.
                let laid = match (t, connected) {
                    (Some(t), true) => {
                        self.st
                            .bound
                            .text(self.doc, id, [].iter(), [].iter(), t, text, false)
                            + cost::anon_alone(self.doc, id)
                    }
                    _ => 0,
                };
                if let Some(t) = t {
                    let (_, cost, written) = self.measure(t);
                    let extra = laid + (2 * written).saturating_sub(cost);
                    if connected
                        && extra > 0
                        && let Err(e) = self.room_for(extra)
                    {
                        self.st.bound.forget();
                        self.release(handle(t));
                        return Err(e);
                    }
                    for c in kids {
                        self.detach_id(c);
                    }
                    self.doc.mutate().append_children(id, &[t]);
                    if connected {
                        self.st.fresh += laid;
                    }
                    self.moved(t, false, cost, written);
                } else {
                    for c in kids {
                        self.detach_id(c);
                    }
                }
            }
            _ => {}
        }
        self.st.touch();
        // Text put into a script JS made (on the script, or on its text child) makes it ready.
        #[cfg(feature = "js-modules")]
        if !self.st.scripts_new.is_empty() {
            self.script_may_run(id);
            if let Some(p) = self.doc.get_node(id).and_then(|n| n.parent) {
                self.script_may_run(p);
            }
        }
        Ok(())
    }

    fn inner_html(&self, node: NodeHandle) -> String {
        let mut out = String::new();
        if let Some(n) = self.node(node) {
            for &c in &n.children {
                if let Some(c) = self.doc.get_node(c).filter(|c| kind_of(c).is_some()) {
                    c.write_outer_html(&mut out);
                }
            }
        }
        self.st.crossed(out.len());
        out
    }

    fn outer_html(&self, node: NodeHandle) -> String {
        let mut out = String::new();
        if let Some(n) = self.node(node) {
            if kind_of(n) == Some(NodeKind::Fragment) {
                return self.inner_html(node);
            }
            n.write_outer_html(&mut out);
        }
        self.st.crossed(out.len());
        out
    }

    fn set_inner_html(&mut self, node: NodeHandle, html: &str) -> Result<(), DomError> {
        self.check_len(html)?;
        let Some(n) = self.node(node) else {
            return Ok(());
        };
        if !matches!(kind_of(n), Some(NodeKind::Element | NodeKind::Fragment)) {
            return Ok(());
        }
        let id = id_of(node);
        let old: Vec<NodeId> = n.children.to_vec();
        // The new content's bound must fit beside the old children, which are alive (and laid
        // out) until the parse is done: a write refused here changes nothing, so a page that
        // keeps trying to grow a full log costs no restyle per try.
        let (nodes, depth) = parse_bounds(html);
        if nodes > PARSE_NODES || depth > PARSE_DEPTH {
            return Err(self.parse_refused(nodes, depth));
        }
        self.room_for_nodes(nodes, nodes * cost::detached_unit() + 2 * html.len())?;
        // A refused write leaves the charge as it was: the old children are back where they
        // were counted (or, after a recount on the way, recounted there).
        let before = (self.st.detached, self.st.written_connected, self.st.fresh);
        let settled = self.st.settled_at;
        for &c in &old {
            self.detach_id(c);
        }
        if let Err(e) = self.parse_into(id, html) {
            self.doc.mutate().append_children(id, &old);
            if self.st.settled_at == settled {
                (self.st.detached, self.st.written_connected, self.st.fresh) = before;
                self.sync();
            } else {
                self.st.changes += 1;
                self.settle();
            }
            return Err(e);
        }
        Ok(())
    }

    fn withdraw_refusal(&mut self) {
        let r = self.st.refusals.get_mut();
        if let Some(kind) = r.last.take() {
            r.lines.pop();
            r.seen &= !kind;
        }
    }

    fn release(&mut self, node: NodeHandle) -> bool {
        let Some(n) = self.node(node) else {
            return false;
        };
        if n.parent.is_some() || n.flags.is_in_document() || matches!(n.data, NodeData::Document(_))
        {
            return false;
        }
        let id = id_of(node);
        // A template's content goes with its template, never on its own.
        if self
            .st
            .contents
            .get(&id)
            .is_some_and(|&t| self.doc.get_node(t).is_some())
        {
            return false;
        }
        if self.st.defer_release {
            self.st.released.push(id);
        } else {
            release_now(self.doc, self.st, id);
        }
        true
    }

    fn query_selector(
        &self,
        root: NodeHandle,
        selector: &str,
    ) -> Result<Option<NodeHandle>, DomError> {
        if self.node(root).is_none() {
            return Ok(None);
        }
        let r = self.doc.query_selector_in(id_of(root), selector);
        Ok(self.selector(r, selector)?.map(handle))
    }

    fn query_selector_all(
        &self,
        root: NodeHandle,
        selector: &str,
    ) -> Result<Vec<NodeHandle>, DomError> {
        if self.node(root).is_none() {
            return Ok(Vec::new());
        }
        let r = self.doc.query_selector_all_in(id_of(root), selector);
        Ok(self
            .selector(r, selector)?
            .into_iter()
            .map(handle)
            .collect())
    }

    fn matches(&self, node: NodeHandle, selector: &str) -> Result<bool, DomError> {
        if self.element(node).is_none() {
            return Ok(false);
        }
        let r = self.doc.matches_selector(id_of(node), selector);
        self.selector(r, selector)
    }

    fn closest(&self, node: NodeHandle, selector: &str) -> Result<Option<NodeHandle>, DomError> {
        if self.element(node).is_none() {
            return Ok(None);
        }
        let r = self.doc.closest(id_of(node), selector);
        Ok(self.selector(r, selector)?.map(handle))
    }

    fn style_property(&self, node: NodeHandle, name: &str) -> Option<String> {
        let id = style::properties::PropertyId::parse_enabled_for_all_content(name).ok()?;
        self.style_block(node, |b| {
            let mut s = String::new();
            let _ = b.property_value_to_css(&id, &mut s);
            s
        })
        .filter(|s| !s.is_empty())
    }

    fn set_style_property(&mut self, node: NodeHandle, name: &str, value: &str) {
        let bytes = name.len() + value.len();
        if self.element(node).is_none()
            || bytes > self.st.script_bytes
            || self.room_for(2 * bytes).is_err()
        {
            return;
        }
        let before = self.style_text(node).len();
        self.doc
            .mutate()
            .set_style_property(id_of(node), name, value);
        self.account_style(node, before);
    }

    fn remove_style_property(&mut self, node: NodeHandle, name: &str) {
        if self.element(node).is_none() {
            return;
        }
        let before = self.style_text(node).len();
        self.doc.mutate().remove_style_property(id_of(node), name);
        self.account_style(node, before);
    }

    fn style_text(&self, node: NodeHandle) -> String {
        self.style_block(node, |b| {
            let mut s = String::new();
            let _ = b.to_css(&mut s);
            s
        })
        .unwrap_or_default()
    }

    fn value(&self, node: NodeHandle) -> Option<String> {
        let el = self.element(node)?.element_data()?;
        match el.text_input_data() {
            Some(t) => Some(t.editor.text().to_string()),
            None => el.attr(local_name!("value")).map(str::to_owned),
        }
    }

    fn set_value(&mut self, node: NodeHandle, value: &str) -> Result<(), DomError> {
        self.set_attr(node, "value", value)?;
        self.st.touched.push(id_of(node));
        Ok(())
    }

    fn checked(&self, node: NodeHandle) -> Option<bool> {
        self.element(node)?.element_data()?.checkbox_input_checked()
    }

    fn set_checked(&mut self, node: NodeHandle, checked: bool) {
        let id = id_of(node);
        let Some(c) = self
            .doc
            .get_node_mut(id)
            .and_then(|n| n.element_data_mut())
            .and_then(|e| e.checkbox_input_checked_mut())
        else {
            return;
        };
        *c = checked;
        // `:checked` restyles the control, with no `touch`: its repaint is `touched`.
        self.st.invalidate_style();
        self.st.touched.push(id);
        if checked {
            self.uncheck_group(id);
        }
    }

    fn border_box(&self, node: NodeHandle) -> Option<DomRect> {
        let n = self.node(node)?;
        if !(n.is_element() || matches!(n.data, NodeData::Document(_)))
            || n.is_shadow_root()
            || !n.flags.is_in_document()
        {
            return None;
        }
        // A box whose layout parent is gone has no place; Blitz's own walk would panic.
        let (x, y) = crate::engine::page_position(self.doc, n)?;
        let s = n.final_layout().size;
        Some(DomRect {
            x,
            y,
            width: s.width,
            height: s.height,
        })
    }

    fn content_box(&self, node: NodeHandle) -> Option<DomRect> {
        let b = self.border_box(node)?;
        let l = self.node(node)?.final_layout();
        let (left, top) = (l.border.left + l.padding.left, l.border.top + l.padding.top);
        let (right, bottom) = (
            l.border.right + l.padding.right,
            l.border.bottom + l.padding.bottom,
        );
        Some(DomRect {
            x: b.x + left,
            y: b.y + top,
            width: (b.width - left - right).max(0.0),
            height: (b.height - top - bottom).max(0.0),
        })
    }

    fn padding_offset(&self, node: NodeHandle) -> Option<(f32, f32)> {
        let l = self.node(node)?.final_layout();
        Some((l.padding.left, l.padding.top))
    }

    fn viewport(&self) -> Option<DomRect> {
        let (width, height) = self.doc.viewport().logical_size();
        let scroll = self.doc.viewport_scroll();
        Some(DomRect {
            x: scroll.x as f32,
            y: scroll.y as f32,
            width,
            height,
        })
    }

    fn media_matches(&mut self, query: &str) -> Option<bool> {
        Some(media_matches(self.doc, query))
    }

    fn computed_value(
        &mut self,
        node: NodeHandle,
        pseudo: Option<Pseudo>,
        name: &str,
        cache: &mut computed::StyleCache,
    ) -> Option<String> {
        if !computed::is_property(name) {
            return None;
        }
        if self.element(node).is_none() {
            return Some(String::new());
        }
        self.flush_style();
        let generation = self.st.style_gen;
        computed::value(
            self.doc,
            self.element(node)?,
            pseudo,
            name,
            cache,
            generation,
        )
    }

    fn is_css_property(&self, name: &str) -> bool {
        computed::is_property(name)
    }

    fn computed_count(
        &mut self,
        node: NodeHandle,
        pseudo: Option<Pseudo>,
        cache: &mut computed::StyleCache,
    ) -> usize {
        if self.element(node).is_none() {
            return 0;
        }
        self.flush_style();
        let generation = self.st.style_gen;
        self.element(node).map_or(0, |n| {
            computed::count(self.doc, n, pseudo, cache, generation)
        })
    }

    fn computed_name(
        &mut self,
        node: NodeHandle,
        pseudo: Option<Pseudo>,
        i: usize,
        cache: &mut computed::StyleCache,
    ) -> Option<String> {
        self.element(node)?;
        self.flush_style();
        let generation = self.st.style_gen;
        computed::name(self.doc, self.element(node)?, pseudo, i, cache, generation)
    }

    fn focused(&self) -> Option<NodeHandle> {
        self.doc.get_focussed_node_id().map(handle)
    }

    fn focus(&mut self, node: NodeHandle) -> bool {
        if self.element(node).is_none() {
            return false;
        }
        self.st.invalidate_style();
        self.doc.set_focus_to(id_of(node))
    }

    #[cfg(feature = "js-modules")]
    fn inserted_scripts(&mut self) -> Vec<NodeHandle> {
        // A script runs once it was ready, also if JS removed it since (as in browsers).
        let ready = std::mem::take(&mut self.st.scripts_ready);
        ready
            .into_iter()
            .filter(|&id| self.doc.get_node(id).is_some())
            .map(handle)
            .collect()
    }

    fn blur(&mut self) {
        self.st.invalidate_style();
        self.doc.clear_focus();
    }

    #[cfg(feature = "shadow-dom")]
    fn attach_shadow(&mut self, host: NodeHandle, open: bool) -> Result<NodeHandle, DomError> {
        use blitz_dom::shadow::{ShadowError, ShadowRootMode};
        if self.node(host).is_none() {
            return Err(DomError::NotFound);
        }
        let id = id_of(host);
        // The root is a node and carries its out-of-line state: charged like a created node.
        self.room_for_nodes(1, cost::detached_unit() + cost::SHADOW_ROOT_UNIT)?;
        let before = self.doc.get_node(id).map_or(0, cost::detached_cost);
        let mode = if open {
            ShadowRootMode::Open
        } else {
            ShadowRootMode::Closed
        };
        let attached = self.doc.mutate().attach_shadow(id, mode);
        let root = match attached {
            Ok(root) => root,
            Err(ShadowError::TooManySheets) => return Err(self.exhausted()),
            Err(_) => return Err(DomError::Hierarchy),
        };
        self.st.note_slot(root);
        // The host's out-of-line state and the root, in the tree of the host: counted as
        // detached with it, or as fresh once it is connected.
        let after = self.doc.get_node(id).map_or(0, cost::detached_cost);
        let added =
            after.saturating_sub(before) + self.doc.get_node(root).map_or(0, cost::detached_cost);
        if self.connected(id) {
            self.st.fresh += added;
        } else {
            self.st.detached += added;
        }
        self.st.touch();
        self.sync();
        Ok(handle(root))
    }

    #[cfg(feature = "shadow-dom")]
    fn shadow_root(&self, host: NodeHandle) -> Option<NodeHandle> {
        self.node(host)?;
        self.doc.shadow_root_of(id_of(host)).map(handle)
    }

    #[cfg(feature = "shadow-dom")]
    fn shadow_host(&self, root: NodeHandle) -> Option<NodeHandle> {
        self.node(root)?;
        self.doc.shadow_host_of(id_of(root)).map(handle)
    }

    #[cfg(feature = "shadow-dom")]
    fn composed_parent(&mut self, node: NodeHandle) -> Option<NodeHandle> {
        self.node(node)?;
        self.doc.flush_shadow_state();
        self.doc.composed_parent(id_of(node)).map(handle)
    }

    #[cfg(feature = "shadow-dom")]
    fn assigned_nodes(&mut self, slot: NodeHandle, flatten: bool) -> Vec<NodeHandle> {
        if self.node(slot).is_none() {
            return Vec::new();
        }
        self.doc.flush_shadow_state();
        let nodes = self.doc.assigned_nodes(id_of(slot), flatten);
        nodes.into_iter().map(handle).collect()
    }

    #[cfg(feature = "shadow-dom")]
    fn assigned_slot(&mut self, node: NodeHandle) -> Option<NodeHandle> {
        self.node(node)?;
        self.doc.flush_shadow_state();
        self.doc.assigned_slot(id_of(node)).map(handle)
    }

    #[cfg(feature = "shadow-dom")]
    fn take_slot_changes(&mut self) -> Vec<NodeHandle> {
        self.doc.flush_shadow_state();
        let slots = self.doc.take_slot_changes();
        slots
            .into_iter()
            .filter(|&s| self.doc.get_node(s).is_some())
            .map(handle)
            .collect()
    }

    #[cfg(feature = "shadow-dom")]
    fn sheet_new(&mut self) -> Result<SheetHandle, DomError> {
        self.st.reconcile_sheets(self.doc);
        self.room_for(cost::sheet_cost(0))?;
        let created = self.doc.mutate().create_sheet();
        let id = created.map_err(|_| self.exhausted())?;
        let handle = self.st.next_sheet;
        self.st.next_sheet += 1;
        let charge = cost::sheet_cost(0);
        self.st.sheets.push(SheetEntry {
            handle,
            id,
            charge,
            released: false,
        });
        self.st.sheet_bytes += charge;
        self.sync();
        Ok(SheetHandle::from_raw(handle))
    }

    #[cfg(feature = "shadow-dom")]
    fn sheet_replace(&mut self, sheet: SheetHandle, css: &str) -> Result<(), DomError> {
        self.check_len(css)?;
        let Some(at) = self.sheet_at(sheet) else {
            return Err(DomError::NotFound);
        };
        let (id, old) = (self.st.sheets[at].id, self.st.sheets[at].charge);
        let selectors = cost::count_selectors(css.as_bytes());
        let new = cost::sheet_cost(selectors);
        // Every distinct list holding the sheet rebuilds its cascade data with the new rules.
        self.doc.flush_shadow_styles();
        self.sync_shadow_styles();
        let (uses, before) = self.doc.shadow_cascade_uses_of_sheet(id);
        let rebuilt = uses * cost::CASCADE_SELECTOR * selectors.saturating_sub(before);
        if new + rebuilt > old {
            self.room_for(new + rebuilt - old)?;
        }
        self.doc
            .mutate()
            .replace_sheet(id, css)
            .map_err(|_| DomError::NotFound)?;
        self.st.sheets[at].charge = new;
        self.st.sheet_bytes = (self.st.sheet_bytes + new).saturating_sub(old);
        self.st.touch();
        self.sync();
        Ok(())
    }

    #[cfg(feature = "shadow-dom")]
    fn sheet_rules(&mut self, sheet: SheetHandle) -> Result<Vec<String>, DomError> {
        let at = self.sheet_at(sheet).ok_or(DomError::NotFound)?;
        self.doc
            .sheet_rule_texts(self.st.sheets[at].id)
            .ok_or(DomError::NotFound)
    }

    #[cfg(feature = "shadow-dom")]
    fn sheet_release(&mut self, sheet: SheetHandle) {
        let Some(at) = self.sheet_at(sheet) else {
            return;
        };
        self.st.invalidate_style();
        self.doc.mutate().release_sheet(self.st.sheets[at].id);
        self.st.sheets[at].released = true;
        self.st.reconcile_sheets(self.doc);
        self.sync();
    }

    #[cfg(feature = "shadow-dom")]
    fn adopt_sheets(&mut self, scope: NodeHandle, sheets: &[SheetHandle]) -> Result<(), DomError> {
        use blitz_dom::shadow::SheetScope;
        let Some(n) = self.node(scope) else {
            return Err(DomError::NotFound);
        };
        let scope = match (&n.data, n.is_shadow_root()) {
            (NodeData::Document(_), _) => SheetScope::Document,
            (_, true) => SheetScope::ShadowRoot(id_of(scope)),
            _ => return Err(DomError::Hierarchy),
        };
        if sheets.len() > blitz_dom::shadow::MAX_ADOPTED_SHEETS {
            return Err(self.exhausted());
        }
        let mut ids = Vec::with_capacity(sheets.len());
        for &s in sheets {
            let at = self.sheet_at(s).ok_or(DomError::NotFound)?;
            if self.st.sheets[at].released {
                return Err(DomError::NotFound);
            }
            ids.push(self.st.sheets[at].id);
        }
        // A list no root built yet gets cascade data of its own: charged, and refused past the
        // room (the engine's count is exact once pending lists are built).
        if let SheetScope::ShadowRoot(root) = scope {
            self.doc.flush_shadow_styles();
            self.sync_shadow_styles();
            let selectors = self.doc.shadow_cascade_cost_of_adoption(root, &ids);
            if selectors > 0 {
                self.room_for(cost::cascade_cost(1, selectors))?;
            }
        }
        self.doc
            .mutate()
            .set_adopted_sheets(scope, &ids)
            .map_err(|_| DomError::NotFound)?;
        // Sheets the old list held alone may be gone now.
        self.st.reconcile_sheets(self.doc);
        self.st.touch();
        self.sync();
        Ok(())
    }

    #[cfg(feature = "shadow-dom")]
    fn set_defined(&mut self, node: NodeHandle, defined: bool) {
        if self.element(node).is_some() {
            self.doc.mutate().set_defined(id_of(node), defined);
            self.st.touch();
        }
    }

    #[cfg(feature = "shadow-dom")]
    fn set_custom_state(&mut self, node: NodeHandle, name: &str, on: bool) {
        if self.element(node).is_none() || name.is_empty() || self.check_len(name).is_err() {
            return;
        }
        let id = id_of(node);
        let had = self.doc.has_custom_state(id, name);
        if had == on {
            return;
        }
        // The state's atom and its slot in the list, as written bytes.
        let weight = name.len() + 8;
        let charged = if on {
            self.charge_written(id, 0, weight)
        } else {
            self.charge_written(id, weight, 0)
        };
        if charged.is_err() {
            return;
        }
        self.doc.mutate().set_custom_state(id, name, on);
        self.st.touch();
    }
}

#[cfg(feature = "shadow-dom")]
impl DomFacade<'_> {
    /// Read the engine's shadow style charge, and bound the cascade data it may build at its
    /// next flush (a `<style>` with new text in a shadow tree, a list no root built yet) to
    /// what the room leaves: past it the engine leaves a root's sheets out.
    fn sync_shadow_styles(&mut self) {
        let st = &mut *self.st;
        st.shadow_styles = cost::shadow_styles_cost(self.doc);
        let stats = self.doc.shadow_cascade_stats();
        let limit = (st.room != usize::MAX).then(|| {
            let free = (st.room()).saturating_sub(st.charge() + st.claim(st.meter.used()));
            stats.selectors + free / cost::CASCADE_SELECTOR
        });
        self.doc.set_shadow_cascade_limit(limit);
        if stats.refused > st.cascade_refused {
            st.cascade_refused = stats.refused;
            let _ = self.refuse(
                Refusal::Styles,
                format!(
                    "shadow styles past the room: {} sheet lists left out",
                    stats.refused
                ),
            );
        }
    }

    /// The entry of a sheet handle the host still holds.
    fn sheet_at(&self, sheet: SheetHandle) -> Option<usize> {
        self.st.sheets.iter().position(|s| s.handle == sheet.raw())
    }
}

impl DomFacade<'_> {
    /// Charge an inline style change by its serialised length against `before`. Its room was
    /// checked against the property's bytes.
    fn account_style(&mut self, node: NodeHandle, before: usize) {
        let after = self.style_text(node).len();
        let id = id_of(node);
        let room = std::mem::replace(&mut self.st.room, usize::MAX);
        let _ = self.charge_written(id, before, after);
        self.st.room = room;
        self.st.touch();
    }

    fn child_named(&self, parent: NodeId, tag: &str) -> Option<NodeHandle> {
        self.doc
            .get_node(parent)?
            .children
            .iter()
            .copied()
            .find(|&c| {
                self.doc
                    .get_node(c)
                    .and_then(Node::element_data)
                    .is_some_and(|e| &*e.name.local == tag)
            })
            .map(handle)
    }
}

/// Free a detached subtree and its charge.
pub(crate) fn release_now(doc: &mut BaseDocument, st: &mut DomState, id: NodeId) {
    let Some(n) = doc.get_node(id) else { return };
    if n.parent.is_some() || n.flags.is_in_document() {
        return;
    }
    // Templates in the subtree take their content with them.
    let mut ids = Vec::new();
    subtree_ids(doc, id, &mut ids);
    let contents: Vec<NodeId> = ids
        .iter()
        .filter_map(|&i| doc.get_node(i)?.element_data()?.template_contents)
        .collect();
    let cost = subtree_cost(doc, id);
    #[cfg(feature = "js-modules")]
    st.scripts_new.retain(|s| !ids.contains(s));
    doc.mutate().remove_and_drop_node(id);
    st.detached = st.detached.saturating_sub(cost);
    st.roots.retain(|&r| r != id);
    st.sync();
    for c in contents {
        st.contents.remove(&c);
        release_now(doc, st, c);
    }
}

/// The network for one host call.
pub(crate) struct HostIo<'a> {
    pub net: &'a mut dyn EngineNet,
    pub streams: &'a mut Streams,
    #[cfg(feature = "js-modules")]
    pub scripts: &'a mut Vec<ReqId>,
    pub page: &'a str,
    pub script_bytes: usize,
    pub nav: &'a mut Option<Nav>,
    pub store_secret: Option<crate::StoreSecret>,
}

/// Headers the core or the adapter sets, which JS may not: the Fetch API's forbidden list,
/// plus `user-agent`. Names starting with `proxy-` or `sec-` are forbidden too.
const FORBIDDEN: [&str; 22] = [
    "accept-charset",
    "accept-encoding",
    "access-control-request-headers",
    "access-control-request-method",
    "connection",
    "content-length",
    "cookie",
    "cookie2",
    "date",
    "dnt",
    "expect",
    "host",
    "keep-alive",
    "origin",
    "referer",
    "set-cookie",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "user-agent",
    "via",
];

/// Most host requests in flight (or finished and not yet taken) at once; more fail.
pub(crate) const MAX_HOST_REQUESTS: usize = 16;
/// Most streams a page's scripts keep open at once.
pub(crate) const MAX_HOST_STREAMS: usize = 8;
/// Largest request body a script may send.
pub(crate) const MAX_REQUEST_BODY: usize = 64 << 10;

fn forbidden(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    FORBIDDEN.contains(&lower.as_str()) || lower.starts_with("proxy-") || lower.starts_with("sec-")
}

/// Whether a header can go on the wire as it is: the name an RFC 7230 token, the value
/// without CR, LF or NUL. The script host refuses others already; this is the backstop.
fn well_formed(name: &str, value: &str) -> bool {
    let token = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
    !name.is_empty()
        && name.bytes().all(token)
        && !value.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0))
}

impl HostIo<'_> {
    /// The request as a script may make it: resolved against the page, same origin only, the
    /// body capped, malformed headers refused and the forbidden ones removed, and marked as
    /// the page's (network safety, `wire.rs`).
    fn prepare(&self, mut request: Request) -> Result<Request, NetError> {
        if request.body.len() > MAX_REQUEST_BODY {
            return Err(NetError::Unsupported(format!(
                "request body over {} KB",
                MAX_REQUEST_BODY >> 10
            )));
        }
        if let Some((k, _)) = request.headers.iter().find(|(k, v)| !well_formed(k, v)) {
            return Err(NetError::Unsupported(format!("malformed header {k:?}")));
        }
        let page = url::Url::parse(self.page).map_err(|e| NetError::Failed(e.to_string()))?;
        let url = page
            .join(&request.url)
            .map_err(|e| NetError::Failed(e.to_string()))?;
        if !same_origin(&page, &url) {
            return Err(NetError::Failed(format!(
                "cross-origin request refused: {url}"
            )));
        }
        request.url = url.into();
        request.max_bytes = if request.max_bytes == 0 {
            self.script_bytes
        } else {
            request.max_bytes.min(self.script_bytes)
        };
        request.allow_stale = false;
        // The wire layer then fails a redirect hop to another origin.
        request.same_origin = true;
        request.headers.retain(|(k, _)| !forbidden(k));
        Ok(request.from_page(self.page))
    }
}

/// A media query list against the document's device, as Stylo evaluates `@media`.
fn media_matches(doc: &mut BaseDocument, query: &str) -> bool {
    use style::context::QuirksMode;
    use style::media_queries::MediaList;
    use style::parser::ParserContext;
    use style::stylesheets::{CssRuleType, Origin, UrlExtraData};
    use style_traits::ParsingMode;
    let Ok(blank) = url::Url::parse("about:blank") else {
        return false;
    };
    let url = UrlExtraData(style::servo_arc::Arc::new(blank));
    let mut context = ParserContext::new(
        Origin::Author,
        &url,
        Some(CssRuleType::Media),
        ParsingMode::DEFAULT,
        QuirksMode::NoQuirks,
        Default::default(),
        None,
        None,
        Default::default(),
    );
    let list = MediaList::parse(&mut context, &mut cssparser::Parser::new(query));
    list.evaluate(
        doc.stylist_device(),
        QuirksMode::NoQuirks,
        &mut style::stylesheets::CustomMediaEvaluator::none(),
    )
}

/// The URL a script's `document.cookie` is for: `url` (the document's now) if it is `http` or
/// `https` and of the page's origin.
fn script_url(page: &str, url: &str) -> Option<url::Url> {
    let page = url::Url::parse(page).ok()?;
    let url = url::Url::parse(url).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.origin() == page.origin()).then_some(url)
}

impl HostNet for HostIo<'_> {
    fn fetch(&mut self, request: Request) -> Result<ReqId, NetError> {
        if self.net.host_requests() >= MAX_HOST_REQUESTS {
            return Err(NetError::Unsupported(format!(
                "more than {MAX_HOST_REQUESTS} requests in flight"
            )));
        }
        let request = self.prepare(request)?;

        Ok(self.net.fetch_host(request))
    }

    fn cancel(&mut self, id: ReqId) {
        self.net.cancel(id);
    }

    fn open(&mut self, request: Request, kind: StreamKind) -> Result<ReqId, NetError> {
        if self.streams.0.len() >= MAX_HOST_STREAMS {
            return Err(NetError::Unsupported(format!(
                "more than {MAX_HOST_STREAMS} streams open"
            )));
        }
        let request = self.prepare(request)?;
        let ws = matches!(kind, StreamKind::WebSocket { .. });
        let id = self
            .net
            .open(request, kind)
            .ok_or_else(|| NetError::Unsupported("streams".into()))?;
        self.streams.insert(id, ws);
        Ok(id)
    }

    fn send(&mut self, id: ReqId, message: Message) {
        if self.streams.contains_key(&id) {
            self.net.send(id, message);
        }
    }

    fn close(&mut self, id: ReqId, code: u16) {
        // A WebSocket stays known until its `Closed`; an EventSource says nothing more.
        if let Some(ws) = self.streams.get(&id).copied() {
            if !ws {
                self.streams.remove(&id);
            }
            self.net.close(id, code);
        }
    }

    fn page_url(&self) -> &str {
        self.page
    }

    fn navigate(&mut self, url: &str) {
        let target = url::Url::parse(self.page).and_then(|p| p.join(url));
        if let Ok(u) = target
            && matches!(u.scheme(), "http" | "https" | "file")
        {
            *self.nav = Some(Nav::Load(u));
        }
    }

    fn back(&mut self) {
        *self.nav = Some(Nav::Back);
    }

    fn store(&mut self) -> &mut dyn BlobStore {
        self.net.store()
    }

    fn store_secret(&self) -> Option<crate::StoreSecret> {
        self.store_secret
    }

    fn cookie(&mut self, url: &str) -> String {
        match (script_url(self.page, url), self.net.jar()) {
            (Some(url), Some((jar, now))) => jar.script_cookies(&url, now),
            _ => String::new(),
        }
    }

    fn set_cookie(&mut self, url: &str, line: &str) {
        if let (Some(url), Some((jar, now))) = (script_url(self.page, url), self.net.jar()) {
            jar.set_from_script(line, &url, now);
        }
    }

    #[cfg(feature = "js-modules")]
    fn can_fetch(&self) -> bool {
        self.net.host_requests() < MAX_HOST_REQUESTS
    }

    #[cfg(feature = "js-modules")]
    fn fetch_script(&mut self, url: &str) -> Result<ReqId, NetError> {
        if self.net.host_requests() >= MAX_HOST_REQUESTS {
            return Err(NetError::Unsupported(format!(
                "more than {MAX_HOST_REQUESTS} requests in flight"
            )));
        }
        let url = url::Url::parse(self.page)
            .and_then(|p| p.join(url))
            .map_err(|e| NetError::Failed(e.to_string()))?;
        if !matches!(url.scheme(), "http" | "https" | "file") {
            return Err(NetError::Unsupported(format!("script URL {url}")));
        }
        // As a `src` script (`collect_scripts`); the core refuses `file:` from a page that is
        // not `file:`, and private targets from a public page.
        let request = Request::get(String::from(url), self.script_bytes).from_page(self.page);
        let id = self.net.fetch_host(request);
        self.scripts.push(id);
        Ok(id)
    }
}

/// Whether a script on `page` may reach `target`: the same host and port, `http`/`ws` on an
/// `http` page and `https`/`wss` on an `https` page; `file:` pages reach `file:` URLs only.
pub(crate) fn same_origin(page: &url::Url, target: &url::Url) -> bool {
    // A `file:` document is an opaque origin of its own: its scripts read no other file (a
    // downloaded page must not `fetch` the user's files and send them out). Its subresources
    // and module imports are not script reads and still load.
    let scheme = match target.scheme() {
        "ws" => "http",
        "wss" => "https",
        s => s,
    };
    scheme == page.scheme()
        && matches!(page.scheme(), "http" | "https")
        && page.host_str() == target.host_str()
        && page.port_or_known_default() == target.port_or_known_default()
}

/// `same_origin` on strings; false if either does not parse.
pub(crate) fn same_origin_str(page: &str, target: &str) -> bool {
    match (url::Url::parse(page), url::Url::parse(target)) {
        (Ok(p), Ok(t)) => same_origin(&p, &t),
        _ => false,
    }
}

// ---- finding the page's scripts ----

/// What a `<script>` element is.
#[derive(PartialEq, Eq)]
enum ScriptType {
    Classic,
    Module,
    /// A data block (`application/json`, templates): not run.
    Other,
}

fn script_type(el: &blitz_dom::node::ElementData) -> ScriptType {
    let Some(t) = el.attr(local_name!("type")) else {
        return ScriptType::Classic;
    };
    let essence = t
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match essence.as_str() {
        ""
        | "text/javascript"
        | "application/javascript"
        | "application/ecmascript"
        | "application/x-ecmascript"
        | "application/x-javascript"
        | "text/ecmascript"
        | "text/javascript1.0"
        | "text/javascript1.1"
        | "text/javascript1.2"
        | "text/javascript1.3"
        | "text/javascript1.4"
        | "text/javascript1.5"
        | "text/jscript"
        | "text/livescript"
        | "text/x-ecmascript"
        | "text/x-javascript" => ScriptType::Classic,
        "module" => ScriptType::Module,
        _ => ScriptType::Other,
    }
}

fn is_script(node: &Node) -> bool {
    node.element_data()
        .is_some_and(|e| e.name.local == local_name!("script"))
}

/// An inline event handler attribute (`onclick` and the like).
fn has_handler(node: &Node) -> bool {
    node.attrs().is_some_and(|a| {
        a.iter().any(|a| {
            let n = &*a.name.local;
            n.len() > 2 && n.as_bytes()[..2].eq_ignore_ascii_case(b"on")
        })
    })
}

/// The document in tree order, skipping `<noscript>` (parsed as markup, but never script
/// content when scripts run). `f` returns false to stop.
fn walk(doc: &BaseDocument, mut f: impl FnMut(&Node) -> bool) {
    let mut stack = vec![doc.root_node().id];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        if node
            .element_data()
            .is_some_and(|e| e.name.local == local_name!("noscript"))
        {
            continue;
        }
        if !f(node) {
            return;
        }
        stack.extend(node.children.iter().rev().copied());
    }
}

/// What a cut at `cut` (or none) leaves of a page's scripts.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ScriptScan {
    /// The kept part has a classic script or an inline handler.
    pub kept: bool,
    /// A classic script is at or after the cut (or the cut is inside one).
    pub dropped: bool,
}

/// Whether a node is a script that runs: a classic one, or a module one when the host runs
/// modules (then a classic one marked `nomodule` does not).
fn runs(node: &Node, modules: bool) -> bool {
    if !is_script(node) {
        return false;
    }
    let Some(e) = node.element_data() else {
        return false;
    };
    match script_type(e) {
        ScriptType::Classic => !(modules && e.attr(local_name!("nomodule")).is_some()),
        ScriptType::Module => modules,
        ScriptType::Other => false,
    }
}

pub(crate) fn scan(doc: &BaseDocument, cut: Option<NodeId>, modules: bool) -> ScriptScan {
    let mut out = ScriptScan::default();
    // A cut inside a script (its text) drops it.
    let mut inside = cut.and_then(|c| doc.get_node(c)).and_then(|n| n.parent);
    while let Some(p) = inside.and_then(|p| doc.get_node(p)) {
        if runs(p, modules) {
            out.dropped = true;
        }
        inside = p.parent;
    }
    let mut past = false;
    walk(doc, |node| {
        past |= Some(node.id) == cut;
        let script = runs(node, modules);
        if past {
            out.dropped |= script;
        } else {
            out.kept |= script || has_handler(node);
        }
        !(out.dropped && past)
    });
    out
}

/// Whether the bytes after a parse stop hold a `<script` (ASCII, any case).
pub(crate) fn has_script_tag(rest: &[u8]) -> bool {
    rest.windows(7).any(|w| w.eq_ignore_ascii_case(b"<script"))
}

/// The kept tree's scripts in tree order, inline with their text, external with their URL
/// resolved: classic ones, and module ones when the host runs modules (then `nomodule` ones
/// are skipped; else modules are logged and skipped, so `nomodule` ones run).
pub(crate) fn collect(
    doc: &BaseDocument,
    base: &str,
    log: &mut Vec<String>,
    modules: bool,
) -> Vec<Slot> {
    let base = url::Url::parse(base).ok();
    let mut out = Vec::new();
    walk(doc, |node| {
        if !is_script(node) {
            return true;
        }
        let Some(el) = node.element_data() else {
            return true;
        };
        let module = script_type(el) == ScriptType::Module;
        if module && !modules {
            log.push("module scripts are not supported; skipped".into());
            return true;
        }
        if !runs(node, modules) {
            return true;
        }
        let slot = match el.attr(local_name!("src")).filter(|s| !s.trim().is_empty()) {
            Some(src) => {
                let url = base.as_ref().and_then(|b| b.join(src.trim()).ok());
                Slot {
                    node: node.id,
                    source: url.is_none().then_some(None),
                    src: Some(url.map_or_else(|| src.to_owned(), Into::into)),
                    module,
                }
            }
            None => Slot {
                node: node.id,
                src: None,
                source: Some(Some(node.text_content())),
                module,
            },
        };
        out.push(slot);
        true
    });
    out
}

/// The scripts ready to hand to the host: those that arrived, in order.
pub(crate) fn page_scripts(slots: &[Slot]) -> Vec<PageScript> {
    slots
        .iter()
        .filter_map(|s| {
            Some(PageScript {
                node: handle(s.node),
                src: s.src.clone(),
                source: s.source.clone()??,
                module: s.module,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use blitz_html::HtmlDocument;

    /// A node detached from the page is one root, and so is one detached from a detached
    /// parent; no recount runs between detaches to merge a repeat.
    #[test]
    fn detaching_adds_each_root_once() {
        let mut doc = HtmlDocument::from_html(
            "<div id=a><p id=b></p></div>",
            blitz_dom::DocumentConfig::default(),
        )
        .into_inner();
        let mut st = DomState {
            room: usize::MAX,
            dom_nodes: usize::MAX,
            ..Default::default()
        };
        let queue = crate::engine::Queue::default();
        let mut d = DomFacade {
            doc: &mut doc,
            st: &mut st,
            loads: &queue,
        };
        let a = d.element_by_id("a").unwrap();
        let b = d.element_by_id("b").unwrap();
        d.detach(a);
        assert_eq!(d.st.roots.len(), 1, "connected to detached");
        d.detach(b);
        assert_eq!(d.st.roots.len(), 2, "detached to detached");
    }
}
