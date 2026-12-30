//! The script hook (docs/js/j2-design.md, ADR 0011): where a script engine plugs into the core.
//!
//! The core collects a page's scripts once it is styled and cut, and calls a [`ScriptHost`] on
//! the DOM thread: to run them, to dispatch events before their default action, with the
//! responses to the requests scripts made, and once per [`tick`](crate::Browser::tick) for
//! timers and queued tasks. The host reads and changes the page through the [`Dom`] facade and
//! reaches the network through [`HostNet`]. Neither has Blitz or engine types in it, so a Rust
//! engine can bind against the same traits.
//!
//! Without a host ([`NoScripts`], the default) none of this runs: a page with scripts is shown
//! as a page without them.

use std::cell::Cell;
use std::rc::Rc;

use crate::blob::BlobStore;
#[cfg(feature = "shadow-dom")]
use crate::events::SheetHandle;
use crate::events::{DomEvent, NodeHandle, Outcome};
use crate::net::{Message, NetError, ReqId, Request, Response, StreamEvent, StreamKind};

/// Which pages run their scripts ([`Config::scripts`](crate::Config::scripts)).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ScriptPolicy {
    /// Every origin, `file:` pages included.
    #[default]
    All,
    /// Only pages whose document URL (after redirects) has one of these origins, written as
    /// `scheme://host[:port]` with the default port left out (`http://192.168.1.50`,
    /// `http://panel.local:8123`). The entry `file:` stands for every local page.
    Origins(Vec<String>),
    /// No page runs scripts.
    Off,
}

impl ScriptPolicy {
    /// Whether a document at `url` may run its scripts.
    pub fn allows(&self, url: &str) -> bool {
        match self {
            ScriptPolicy::All => true,
            ScriptPolicy::Off => false,
            ScriptPolicy::Origins(list) => {
                let Ok(url) = url::Url::parse(url) else {
                    return false;
                };
                if url.scheme() == "file" {
                    return list.iter().any(|o| o.trim() == "file:");
                }
                let origin = url.origin();
                origin.is_tuple()
                    && list
                        .iter()
                        .any(|o| url::Url::parse(o.trim()).is_ok_and(|o| o.origin() == origin))
            }
        }
    }
}

/// A script of the page, in tree order, ready to run.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct PageScript {
    /// The `<script>` element.
    pub node: NodeHandle,
    /// The resolved `src` URL (after redirects, for a module), or `None` for an inline script.
    pub src: Option<String>,
    /// The script's text.
    pub source: String,
    /// A module script (`type="module"`): only for a host whose
    /// [`modules`](ScriptHost::modules) says yes; its imports are the host's to fetch.
    pub module: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

/// A line for the board's log: console output, a script error, an unsupported API used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLine {
    pub level: LogLevel,
    pub message: String,
}

impl LogLine {
    pub fn new(level: LogLevel, message: impl Into<String>) -> Self {
        Self {
            level,
            message: message.into(),
        }
    }
}

/// A script engine, called by the core on the DOM thread (docs/js/j2-design.md, section 2).
///
/// Per document: [`start`](Self::start) once, after the first cut, with every script in;
/// then [`dispatch`](Self::dispatch), [`on_response`](Self::on_response) and
/// [`run_tasks`](Self::run_tasks) as things happen; [`unload`](Self::unload) when the next
/// navigation starts. A page that runs no scripts (policy, no scripts, a script lost to the
/// cut) gets no call at all.
pub trait ScriptHost {
    /// Whether this host runs anything. [`NoScripts`] says no, and the core skips the script
    /// code entirely, the JS reservation included.
    fn enabled(&self) -> bool {
        true
    }

    /// Run the page's scripts in order, then fire `DOMContentLoaded`. Called in the tick after
    /// the first cut once every `src` script arrived or failed (failed ones are left out and
    /// logged). The core dispatches `load` ([`EventKind::Load`](crate::EventKind::Load)) at a
    /// later tick, once no subresource is in flight. A host that fetches more first (a module's
    /// imports) runs the rest from [`run_tasks`](Self::run_tasks), and holds `load` until
    /// `DOMContentLoaded` has fired.
    fn start(&mut self, cx: &mut HostCx, scripts: &[PageScript]);

    /// An event before its default action, as for [`EventSink`](crate::EventSink): `path`
    /// runs from the root to the target. The app's sink is called after the host; either
    /// one's `default_prevented` cancels the default action. Only after [`start`](Self::start).
    fn dispatch(&mut self, cx: &mut HostCx, event: &DomEvent, path: &[NodeHandle]) -> Outcome;

    /// The response to a request made with [`HostNet::fetch`].
    fn on_response(&mut self, cx: &mut HostCx, id: ReqId, result: Result<Response, NetError>);

    /// An event of a stream opened with [`HostNet::open`]: `Open`, data, then `Closed` (not after
    /// the host closed an EventSource). Events of streams the host no longer has are not
    /// delivered. Only after [`start`](Self::start).
    fn on_stream(&mut self, _cx: &mut HostCx, _id: ReqId, _event: StreamEvent) {}

    /// Due timers, queued tasks and microtasks, within `budget_ms`; the rest waits for the
    /// next tick. Called once per tick after [`start`](Self::start).
    fn run_tasks(&mut self, cx: &mut HostCx, budget_ms: u32);

    /// When the next timer is due, on the engine clock ([`HostCx::now_ms`]), if any.
    fn next_wake(&self) -> Option<u64>;

    /// A navigation starts: drop the page's context. The old document is already gone.
    fn unload(&mut self);

    /// The meter of the engine's heap (docs/js/j2-design.md, section 4): the host counts its
    /// live bytes into it and refuses allocations past its limit; the core sets the limit and
    /// counts the live bytes against the page budget. The core takes it once, in
    /// [`Browser::with_scripts`](crate::Browser::with_scripts). `None`: the host's heap is not
    /// counted (only for hosts whose heap is outside the page budget).
    fn meter(&self) -> Option<JsMeter> {
        None
    }

    /// Collect garbage now. The core calls it outside JS entries, before it would cut the page
    /// or refuse a resource because of the live JS bytes.
    fn gc(&mut self) {}

    /// Whether the host runs module scripts (`type="module"`) and fetches their imports with
    /// [`HostNet::fetch_script`]. Then the core hands it module scripts too, skips `nomodule`
    /// ones, and reports the script elements JS inserts ([`Dom::inserted_scripts`]). Only
    /// with the core's `js-modules` feature; without it, or when this says no, module
    /// scripts are skipped and inserted scripts never run.
    fn modules(&self) -> bool {
        false
    }
}

/// Live bytes of a script engine's heap and the most it may hold, shared by the host and the
/// core on the DOM thread.
///
/// The page and its scripts share one budget: the page's ledger plus the live JS bytes stays
/// within [`Limits::page_heap`](crate::Limits::page_heap). The core keeps
/// [`limit`](Self::limit) at what the page leaves, lowered whenever a script's DOM write is
/// charged; the host's allocator adds and removes bytes with [`add`](Self::add) and
/// [`sub`](Self::sub) and refuses an allocation that would pass the limit
/// ([`fits`](Self::fits)), which the engine reports as out of memory.
#[derive(Clone, Debug)]
pub struct JsMeter(Rc<MeterCells>);

#[derive(Debug)]
struct MeterCells {
    used: Cell<usize>,
    limit: Cell<usize>,
}

impl Default for JsMeter {
    fn default() -> Self {
        Self(Rc::new(MeterCells {
            used: Cell::new(0),
            limit: Cell::new(usize::MAX),
        }))
    }
}

impl JsMeter {
    /// Live bytes.
    pub fn used(&self) -> usize {
        self.0.used.get()
    }

    /// The most the heap may hold; `usize::MAX` before the core set one.
    pub fn limit(&self) -> usize {
        self.0.limit.get()
    }

    /// Whether `bytes` more fit under the limit.
    pub fn fits(&self, bytes: usize) -> bool {
        self.used().saturating_add(bytes) <= self.limit()
    }

    pub fn add(&self, bytes: usize) {
        self.0.used.set(self.used() + bytes);
    }

    pub fn sub(&self, bytes: usize) {
        self.0.used.set(self.used().saturating_sub(bytes));
    }

    pub fn set_used(&self, bytes: usize) {
        self.0.used.set(bytes);
    }

    /// Set by the core at every JS entry and after every charge; a host sets it only while no
    /// browser has the meter (tests, measurement).
    pub fn set_limit(&self, bytes: usize) {
        self.0.limit.set(bytes);
    }
}

/// What the page side leaves the scripts beyond their live bytes: DOM writes, cuts and
/// resources never take the JS limit below `used + js_slack(used)`, and the host stops a page
/// only when its heap, after a collection, cannot take that much more (docs/js/j2-design.md,
/// section 4). An eighth of the heap, at least 64 KB and at most 1 MB: above the collector's
/// pacing margin (a sixteenth of the limit), so the page's writes never make QuickJS collect
/// at every object.
pub fn js_slack(used: usize) -> usize {
    (used / 8).clamp(64 << 10, 1 << 20)
}

/// The default host: runs no scripts.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoScripts;

impl ScriptHost for NoScripts {
    fn enabled(&self) -> bool {
        false
    }
    fn start(&mut self, _cx: &mut HostCx, _scripts: &[PageScript]) {}
    fn dispatch(&mut self, _cx: &mut HostCx, _event: &DomEvent, _path: &[NodeHandle]) -> Outcome {
        Outcome::default()
    }
    fn on_response(&mut self, _cx: &mut HostCx, _id: ReqId, _r: Result<Response, NetError>) {}
    fn run_tasks(&mut self, _cx: &mut HostCx, _budget_ms: u32) {}
    fn next_wake(&self) -> Option<u64> {
        None
    }
    fn unload(&mut self) {}
}

/// What a host call may use. Built by the core for the length of one call.
pub struct HostCx<'a> {
    /// The document.
    pub dom: &'a mut dyn Dom,
    /// Requests, through the core's HTTP cache, cookie and decoding layers.
    pub net: &'a mut dyn HostNet,
    /// The engine clock in milliseconds.
    pub now_ms: u64,
    /// [`Config::user_agent`](crate::Config::user_agent): what `navigator.userAgent` says.
    pub user_agent: &'a str,
    /// [`Config::time_zone`](crate::Config::time_zone): the default zone of `Intl`.
    pub time_zone: &'a str,
    /// The board's log.
    pub log: &'a mut dyn FnMut(LogLine),
}

/// The network as scripts see it (docs/js/j2-design.md, section 6).
pub trait HostNet {
    /// Start a request. Only the page's own origin is allowed (a `file:` page reaches
    /// nothing); a relative URL is resolved against the page. The core caps the request body
    /// at 64 KB (`MAX_REQUEST_BODY`) and the response at
    /// [`Limits::script_bytes`](crate::Limits::script_bytes), removes the forbidden request
    /// headers (`FORBIDDEN`: `Cookie`, `Host`, `Origin`, `Proxy-*`, `Sec-*` and more) and
    /// never answers with a stale stored copy. A refused request returns the
    /// error at once; otherwise the response comes through [`ScriptHost::on_response`],
    /// also when it fails (a redirect to another origin fails it).
    fn fetch(&mut self, request: Request) -> Result<ReqId, NetError>;

    /// Drop a request: no response will come for it.
    fn cancel(&mut self, id: ReqId);

    /// Open a stream (EventSource or WebSocket) with the rules of [`fetch`](Self::fetch)
    /// (the page's origin, `ws:` and `wss:` for the same host count as `http:` and `https:`).
    /// Its events come through [`ScriptHost::on_stream`]. `Unsupported` when the `Net` has no
    /// streams: a permanent failure, not worth a retry.
    fn open(&mut self, request: Request, kind: StreamKind) -> Result<ReqId, NetError>;

    /// Send a message on a WebSocket opened here (only after its `Open`).
    fn send(&mut self, id: ReqId, message: Message);

    /// Close a stream opened here. A WebSocket still delivers its `Closed`; an EventSource
    /// delivers nothing more.
    fn close(&mut self, id: ReqId, code: u16);

    /// The page's URL: what relative request URLs resolve against.
    fn page_url(&self) -> &str;

    /// Load `url` (resolved against the page, any origin, `http`, `https` or `file`) as a
    /// link would, once the host call returns: `location.href = ...`. A later call replaces
    /// an earlier one. The core ignores a URL it cannot resolve to one of those schemes.
    fn navigate(&mut self, url: &str);

    /// Go back one page, as [`Browser::back`](crate::Browser::back), once the host call
    /// returns. Does nothing at the start of the history.
    fn back(&mut self);

    /// The browser's store (`localStorage` lives there). The HTTP cache holds it too, which
    /// is why it is reached through the network.
    fn store(&mut self) -> &mut dyn BlobStore;

    /// [`Config::store_secret`](crate::Config::store_secret): what the host may key and
    /// authenticate the code it keeps in the store with. `None`: keep no code there.
    fn store_secret(&self) -> Option<crate::StoreSecret> {
        None
    }

    /// `document.cookie` at `url`, the document's URL now (`pushState` may have changed its
    /// path): the cookies scripts may read (not `HttpOnly`), as `a=1; b=2`. Empty for a page
    /// that is not `http` or `https`, and for a URL of another origin than the page's.
    fn cookie(&mut self, _url: &str) -> String {
        String::new()
    }

    /// `document.cookie = line` at `url`, as for [`cookie`](Self::cookie): one `Set-Cookie`
    /// line. An `HttpOnly` cookie is refused, and so is any on a page that is not `http` or
    /// `https`.
    fn set_cookie(&mut self, _url: &str, _line: &str) {}

    /// Fetch a script's code (a module, a module's import, a script element JS inserted) by
    /// the rule for `src` scripts: any origin, as a classic `src` (a script runs as the
    /// page's own code), with the network safety rules for the page's requests
    /// ([`Request::from_page`]), through the cache, at most
    /// [`Limits::script_bytes`](crate::Limits::script_bytes). `url` is resolved against the
    /// page; only `http`, `https` and `file` URLs. The response comes through
    /// [`ScriptHost::on_response`], from wherever redirects led (its `url`). `Unsupported`
    /// without the core's `js-modules` feature.
    fn fetch_script(&mut self, _url: &str) -> Result<ReqId, NetError> {
        Err(NetError::Unsupported("script fetches".into()))
    }

    /// Whether a request may start now: false while the page's scripts hold every slot of the
    /// core's bound on requests in flight (a host queues its own fetches until then).
    fn can_fetch(&self) -> bool {
        true
    }
}

/// What a node is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum NodeKind {
    Document,
    Element,
    Text,
    Comment,
    /// From [`Dom::create_fragment`], [`Dom::parse_fragment`] or a template's content.
    Fragment,
}

pub use crate::computed::StyleCache;

/// The generated box of an element that `getComputedStyle(el, pseudo)` reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pseudo {
    Before,
    After,
}

/// A box in page coordinates (CSS px), from the last layout.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DomRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// One rule of a style sheet as the CSSOM shows it (`CSSRule`), by its [path](Dom::cssom_rule):
/// the interface to give the host's object and its string attributes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CssRule {
    /// The CSSOM interface name (`CSSStyleRule`, `CSSMediaRule`, ...).
    pub interface: &'static str,
    /// The legacy `CSSRule.type` constant (0 for rules without one).
    pub rule_type: u16,
    /// `CSSRule.cssText`.
    pub css_text: String,
    /// Whether the rule has a rule list of its own (`cssRules`).
    pub has_rules: bool,
    /// Whether the rule has a `style` declaration block.
    pub has_style: bool,
    /// The interface's string attributes (`selectorText`, `conditionText`, `name`, ...).
    pub attributes: Vec<(&'static str, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DomError {
    /// The page heap would pass its budget, or a string is over
    /// [`Limits::script_bytes`](crate::Limits::script_bytes) (JS: `RangeError`).
    HeapExhausted,
    /// A selector that does not parse (JS: `SyntaxError`).
    Syntax(String),
    /// An insertion that would make a node its own ancestor, or into a node that cannot
    /// have children (JS: `HierarchyRequestError`).
    Hierarchy,
    /// The reference node is not a child of the parent (JS: `NotFoundError`).
    NotFound,
    /// A style sheet write the CSSOM refuses, by `DOMException` name (`IndexSizeError`,
    /// `InvalidStateError`, `NotSupportedError`).
    Cssom(&'static str),
}

impl std::fmt::Display for DomError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DomError::HeapExhausted => f.write_str("page heap exhausted"),
            DomError::Syntax(s) => write!(f, "invalid selector: {s}"),
            DomError::Hierarchy => f.write_str("hierarchy request error"),
            DomError::NotFound => f.write_str("node not found"),
            DomError::Cssom(name) => write!(f, "style sheet change refused: {name}"),
        }
    }
}

/// One change the facade made to the tree, an attribute or character data, for
/// `MutationObserver` ([`Dom::record_mutations`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mutation {
    /// Children added to or removed from `target`: all of one insertion (a fragment's children
    /// together) or one replacement (`innerHTML`, `textContent`). The siblings are those of the
    /// added nodes, or of the removed one, at the change.
    ChildList {
        target: NodeHandle,
        added: Vec<NodeHandle>,
        removed: Vec<NodeHandle>,
        previous_sibling: Option<NodeHandle>,
        next_sibling: Option<NodeHandle>,
    },
    /// An attribute was set (also to the value it had) or removed; `style` for a change to
    /// the inline style. `old_value` is the attribute's text before, `None` if it had none.
    Attributes {
        target: NodeHandle,
        name: String,
        old_value: Option<String>,
    },
    /// The data of a text or comment node was set.
    CharacterData {
        target: NodeHandle,
        old_value: String,
    },
}

/// What [`Dom::take_mutations`] returns.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mutations {
    /// The records since the last call, in order.
    pub records: Vec<Mutation>,
    /// Records that did not fit the facade's log (at most 16 384 pending, and 1 MB of old
    /// values) and were dropped.
    pub dropped: usize,
}

/// The document as scripts see it: nodes by [`NodeHandle`], strings in and out.
///
/// A handle whose node is gone (cut by the ledger, or released) does not resolve: reads
/// return `None`, `""` or empty lists, writes do nothing. Removing a node only detaches it;
/// [`release`](Self::release) frees a detached subtree. Every change reaches the next frame
/// through the core's usual restyle, cut and damage path. Nodes that scripts create and the
/// bytes they write are charged to the page heap: a call that would pass the budget fails
/// with [`DomError::HeapExhausted`] and changes nothing.
pub trait Dom {
    // ---- tree reads ----
    fn document(&self) -> NodeHandle;
    fn document_element(&self) -> Option<NodeHandle>;
    fn head(&self) -> Option<NodeHandle>;
    fn body(&self) -> Option<NodeHandle>;
    fn kind(&self, node: NodeHandle) -> Option<NodeKind>;
    /// An element's tag, lowercase.
    fn tag(&self, node: NodeHandle) -> Option<String>;
    fn parent(&self, node: NodeHandle) -> Option<NodeHandle>;
    fn children(&self, node: NodeHandle) -> Vec<NodeHandle>;
    fn first_child(&self, node: NodeHandle) -> Option<NodeHandle>;
    fn last_child(&self, node: NodeHandle) -> Option<NodeHandle>;
    fn next_sibling(&self, node: NodeHandle) -> Option<NodeHandle>;
    fn previous_sibling(&self, node: NodeHandle) -> Option<NodeHandle>;
    /// `textContent`: a text or comment node's data, else the text of all descendants.
    fn text(&self, node: NodeHandle) -> String;
    /// Whether the node is in the document.
    fn is_connected(&self, node: NodeHandle) -> bool;
    /// Whether the handle still resolves.
    fn exists(&self, node: NodeHandle) -> bool;
    fn element_by_id(&self, id: &str) -> Option<NodeHandle>;
    /// A `<template>`'s content fragment.
    fn template_content(&mut self, node: NodeHandle) -> Option<NodeHandle>;

    // ---- attributes ----
    /// The URL a responsive `<img>` (a `srcset`, or in a `<picture>`) chose, for `currentSrc`;
    /// `None` for any other node (the caller falls back to `src`).
    fn chosen_image(&self, _node: NodeHandle) -> Option<String> {
        None
    }
    fn attr(&self, node: NodeHandle, name: &str) -> Option<String>;
    /// Qualified names (`xlink:href`) and values, in order.
    fn attrs(&self, node: NodeHandle) -> Vec<(String, String)>;
    /// How many attributes `node` has.
    fn attr_count(&self, node: NodeHandle) -> usize {
        self.attrs(node).len()
    }
    /// The `i`th of [`attrs`](Self::attrs).
    fn attr_at(&self, node: NodeHandle, i: usize) -> Option<(String, String)> {
        self.attrs(node).into_iter().nth(i)
    }
    fn set_attr(&mut self, node: NodeHandle, name: &str, value: &str) -> Result<(), DomError>;
    fn remove_attr(&mut self, node: NodeHandle, name: &str);

    // ---- creating ----
    fn create_element(&mut self, tag: &str) -> Result<NodeHandle, DomError>;
    fn create_text(&mut self, text: &str) -> Result<NodeHandle, DomError>;
    fn create_comment(&mut self, text: &str) -> Result<NodeHandle, DomError>;
    fn create_fragment(&mut self) -> Result<NodeHandle, DomError>;
    fn clone_node(&mut self, node: NodeHandle, deep: bool) -> Result<NodeHandle, DomError>;
    /// Parse `html` as the children of a new fragment (`DOMParser`, `insertAdjacentHTML`).
    fn parse_fragment(&mut self, html: &str) -> Result<NodeHandle, DomError>;

    // ---- changing the tree ----
    /// Insert `node` into `parent` before `before`, or at the end. A fragment inserts its
    /// children. A node that is elsewhere is moved.
    fn insert_before(
        &mut self,
        parent: NodeHandle,
        node: NodeHandle,
        before: Option<NodeHandle>,
    ) -> Result<(), DomError>;
    /// Take the node out of its parent; it and its subtree stay valid, detached.
    fn detach(&mut self, node: NodeHandle);
    /// `textContent` setter: a text or comment node's data, else the children are detached
    /// and replaced by one text node.
    fn set_text(&mut self, node: NodeHandle, text: &str) -> Result<(), DomError>;
    fn inner_html(&self, node: NodeHandle) -> String;
    fn outer_html(&self, node: NodeHandle) -> String;
    /// The children are detached and `html` is parsed in their place, in the node's context.
    fn set_inner_html(&mut self, node: NodeHandle, html: &str) -> Result<(), DomError>;
    /// Free a detached subtree. Returns false (and does nothing) for a node in the document
    /// or one with a parent.
    fn release(&mut self, node: NodeHandle) -> bool;
    /// The write refused last succeeded when the host retried it (after a collection): its
    /// refusal is not logged after all. Within the same host call only.
    fn withdraw_refusal(&mut self) {}
    /// A count that moves whenever what a refused write was measured against may have changed
    /// (a write, a recount, a new host call). The same count and no more JS bytes in use than
    /// at the last retry mean that retrying a refused write (after a collection) is refused
    /// again, so a page that loops on refusals does not pay for the retry each time. `None`
    /// when the facade does not know: always retry.
    fn budget_epoch(&self) -> Option<u64> {
        None
    }

    // ---- selectors ----
    /// The first descendant of `root` that matches.
    fn query_selector(
        &self,
        root: NodeHandle,
        selector: &str,
    ) -> Result<Option<NodeHandle>, DomError>;
    fn query_selector_all(
        &self,
        root: NodeHandle,
        selector: &str,
    ) -> Result<Vec<NodeHandle>, DomError>;
    fn matches(&self, node: NodeHandle, selector: &str) -> Result<bool, DomError>;
    fn closest(&self, node: NodeHandle, selector: &str) -> Result<Option<NodeHandle>, DomError>;

    // ---- inline style ----
    fn style_property(&self, node: NodeHandle, name: &str) -> Option<String>;
    /// `important` is CSSOM's priority; a write that changes nothing changes nothing.
    fn set_style_property(&mut self, node: NodeHandle, name: &str, value: &str, important: bool);
    /// A declaration for the host's own elements (the shadow shim's root): in the block only,
    /// not in the `style` attribute, so the page's markup does not show it.
    fn set_internal_style_property(&mut self, node: NodeHandle, name: &str, value: &str);
    fn remove_style_property(&mut self, node: NodeHandle, name: &str);
    /// `style.cssText`: the inline declarations, serialised.
    fn style_text(&self, node: NodeHandle) -> String;

    // ---- form controls ----
    /// A text field's text, else the `value` attribute.
    fn value(&self, node: NodeHandle) -> Option<String>;
    fn set_value(&mut self, node: NodeHandle, value: &str) -> Result<(), DomError>;
    fn checked(&self, node: NodeHandle) -> Option<bool>;
    /// Checking a radio button unchecks the others of its group.
    fn set_checked(&mut self, node: NodeHandle, checked: bool);

    // ---- layout and focus ----
    /// The border box from the last layout (possibly stale: JS never forces a layout).
    fn border_box(&self, node: NodeHandle) -> Option<DomRect>;

    /// The content box from the last layout: the border box less borders and padding
    /// (`ResizeObserver`). `None`: no box, or not known.
    fn content_box(&self, _node: NodeHandle) -> Option<DomRect> {
        None
    }

    /// The padding's left and top widths (`ResizeObserver`'s `contentRect.x` and `y`).
    fn padding_offset(&self, _node: NodeHandle) -> Option<(f32, f32)> {
        None
    }

    /// The resolved value of a CSS property (`getComputedStyle`): `name` is a CSS name, a
    /// shorthand or a custom property. Styles are flushed first, layout is not: used values
    /// (`width`, percentage paddings) come from the last layout. `""`: not set, or the element
    /// has no style (detached). `None`: `name` is no property.
    /// `cache` is the caller's, kept for the life of its object: it holds a cascade that had to
    /// be computed on demand.
    fn computed_value(
        &mut self,
        _node: NodeHandle,
        _pseudo: Option<Pseudo>,
        _name: &str,
        _cache: &mut StyleCache,
    ) -> Option<String> {
        None
    }

    /// Whether `name` is a property `getComputedStyle` answers (a longhand, a shorthand or
    /// `--custom`), whatever the element.
    fn is_css_property(&self, _name: &str) -> bool {
        false
    }

    /// How many names `getComputedStyle` lists (`length`): the longhands, then the custom
    /// properties of the element. 0 without a style.
    fn computed_count(
        &mut self,
        _node: NodeHandle,
        _pseudo: Option<Pseudo>,
        _cache: &mut StyleCache,
    ) -> usize {
        0
    }

    /// The `i`th name of the list (`item`), without building it.
    fn computed_name(
        &mut self,
        _node: NodeHandle,
        _pseudo: Option<Pseudo>,
        _i: usize,
        _cache: &mut StyleCache,
    ) -> Option<String> {
        None
    }

    /// The viewport in CSS px: `x` and `y` are how far the page is scrolled, `width` and
    /// `height` its size (`innerWidth`, `scrollY`, `screen`). `None`: not known.
    fn viewport(&self) -> Option<DomRect> {
        None
    }

    /// Whether a media query list matches now, as it would in `@media` (`matchMedia`):
    /// the viewport's size, `prefers-color-scheme` and the rest as the style engine sees them.
    /// An invalid query matches nothing. `None`: not evaluated.
    fn media_matches(&mut self, _query: &str) -> Option<bool> {
        None
    }
    /// Submit `form` (`form.submit()`): queue the navigation its method and action ask for,
    /// with the entry list of its controls (and `submitter`'s own name and value). The
    /// engine performs it after the host call, as for a click. No `submit` event, no
    /// validation. `NotFound` if `form` is no form, or the host cannot submit.
    fn submit_form(
        &mut self,
        _form: NodeHandle,
        _submitter: Option<NodeHandle>,
    ) -> Result<(), DomError> {
        Err(DomError::NotFound)
    }
    fn focused(&self) -> Option<NodeHandle>;
    fn focus(&mut self, node: NodeHandle) -> bool;
    fn blur(&mut self);

    // ---- scripts ----
    /// Script elements that JS created (`createElement`) and that became ready to run since
    /// the last call: connected with a `src` or text, each once (also if removed since). Scripts parsed from markup
    /// (`innerHTML`, `insertAdjacentHTML`, `DOMParser`) never run, as in browsers. Empty
    /// unless the host runs [modules](ScriptHost::modules) (the core's `js-modules` feature).
    fn inserted_scripts(&mut self) -> Vec<NodeHandle> {
        Vec::new()
    }

    // ---- CSSOM: the sheets of `<style>` and `<link>` elements (docs/js/web-apis.md) ----
    // A sheet is named by its owner element, a rule by the owner and a path of indexes from the
    // sheet's rule list down through the rule lists of grouping rules (`@media`, ...); the empty
    // path is the sheet's own list. A path names a position, not a rule: after an insert or
    // delete before it, it names what moved there. Without an owner that holds a sheet (not
    // connected, not loaded, not a stylesheet link, in a shadow tree) reads are empty and writes
    // are `NotFound`.
    /// The owners of the document's sheets (`document.styleSheets`), in tree order.
    fn cssom_sheets(&self) -> Vec<NodeHandle> {
        Vec::new()
    }
    /// Whether `owner` holds a sheet (`.sheet` is not null).
    fn cssom_has_sheet(&self, owner: NodeHandle) -> bool {
        let _ = owner;
        false
    }
    /// `CSSStyleSheet.disabled`.
    fn cssom_disabled(&self, owner: NodeHandle) -> bool {
        let _ = owner;
        false
    }
    fn cssom_set_disabled(&mut self, owner: NodeHandle, disabled: bool) {
        let _ = (owner, disabled);
    }
    /// The length of the rule list at `path` (`cssRules.length`).
    fn cssom_rule_count(&self, owner: NodeHandle, path: &[usize]) -> Option<usize> {
        let _ = (owner, path);
        None
    }
    /// The rule at `path`, as the CSSOM shows it.
    fn cssom_rule(&self, owner: NodeHandle, path: &[usize]) -> Option<CssRule> {
        let _ = (owner, path);
        None
    }
    /// The id of the rule at `path`, which names that rule from now on: the path it has
    /// follows the inserts and deletes made through this trait (`cssom_rule_path`). Ids are
    /// never reused on a page. `None` when there is no such rule. A rule's entry (96 B and 8 B
    /// a level of its path) is charged when it is first asked for, and lasts until the rule
    /// is deleted or its sheet replaced: `HeapExhausted` when the page budget has no room.
    fn cssom_rule_id(
        &mut self,
        owner: NodeHandle,
        path: &[usize],
    ) -> Result<Option<u64>, DomError> {
        let _ = (owner, path);
        Ok(None)
    }
    /// The path of rule `id` now; `None` once it is deleted (with the rule list it was in) or
    /// its sheet is replaced (the `<style>` got new text, or the owner left the document).
    fn cssom_rule_path(&mut self, owner: NodeHandle, id: u64) -> Option<Vec<usize>> {
        let _ = (owner, id);
        None
    }
    /// `insertRule(rule, index)` into the list at `path`; the index it landed at. A sheet holds
    /// 16 384 rules at most, and the rule's bytes are charged to the page: `HeapExhausted` past
    /// either. `Syntax`, `Hierarchy` and `Cssom("IndexSizeError")` as the CSSOM has them.
    fn cssom_insert_rule(
        &mut self,
        owner: NodeHandle,
        path: &[usize],
        rule: &str,
        index: usize,
    ) -> Result<usize, DomError> {
        let _ = (owner, path, rule, index);
        Err(DomError::NotFound)
    }
    /// `deleteRule(index)` from the list at `path`.
    fn cssom_delete_rule(
        &mut self,
        owner: NodeHandle,
        path: &[usize],
        index: usize,
    ) -> Result<(), DomError> {
        let _ = (owner, path, index);
        Err(DomError::NotFound)
    }
    /// The rule's `style.cssText`.
    fn cssom_style_text(&self, owner: NodeHandle, path: &[usize]) -> Option<String> {
        let _ = (owner, path);
        None
    }
    /// The names of the rule's declarations, in order (`style.item(i)`).
    fn cssom_style_names(&self, owner: NodeHandle, path: &[usize]) -> Option<Vec<String>> {
        let _ = (owner, path);
        None
    }
    /// A declaration's value and whether it is `!important` (`getPropertyValue`,
    /// `getPropertyPriority`); empty for a property the rule does not set.
    fn cssom_style_get(
        &self,
        owner: NodeHandle,
        path: &[usize],
        property: &str,
    ) -> Option<(String, bool)> {
        let _ = (owner, path, property);
        None
    }
    /// `style.setProperty(property, value, priority)`; an invalid value changes nothing, an
    /// empty one removes the property.
    fn cssom_style_set(
        &mut self,
        owner: NodeHandle,
        path: &[usize],
        property: &str,
        value: &str,
        important: bool,
    ) -> Result<(), DomError> {
        let _ = (owner, path, property, value, important);
        Err(DomError::NotFound)
    }
    /// `style.cssText = css`: the rule's declarations are replaced by those of `css`. A rule
    /// without a declaration block that takes this is `Cssom("NotSupportedError")`.
    fn cssom_style_set_text(
        &mut self,
        owner: NodeHandle,
        path: &[usize],
        css: &str,
    ) -> Result<(), DomError> {
        let _ = (owner, path, css);
        Err(DomError::NotFound)
    }
    /// Whether `property` (a CSS name) is one the engine has, so `style.<camelCase> = value`
    /// is a declaration and not an expando.
    fn cssom_property_known(&self, property: &str) -> bool {
        let _ = property;
        false
    }
    /// `style.removeProperty(property)`: the value it had.
    fn cssom_style_remove(
        &mut self,
        owner: NodeHandle,
        path: &[usize],
        property: &str,
    ) -> Result<String, DomError> {
        let _ = (owner, path, property);
        Err(DomError::NotFound)
    }

    // ---- shadow DOM (feature `shadow-dom`; docs/js/shadow-dom.md) ----
    /// Attach a shadow root to the element `host` (`attachShadow`) and return it. A root has
    /// [`NodeKind::Fragment`] and no tag, its [`parent`](Self::parent) is `None`, and its
    /// children are its own light tree; the host's children are rendered only where the root's
    /// slots take them. Charged like a created node. `Hierarchy` if `host` is not an element or
    /// already has a root.
    #[cfg(feature = "shadow-dom")]
    fn attach_shadow(&mut self, host: NodeHandle, open: bool) -> Result<NodeHandle, DomError>;
    /// The shadow root of `host`, whatever its mode (hiding a closed one is the host's job).
    #[cfg(feature = "shadow-dom")]
    fn shadow_root(&self, host: NodeHandle) -> Option<NodeHandle>;
    /// The host of a shadow root.
    #[cfg(feature = "shadow-dom")]
    fn shadow_host(&self, root: NodeHandle) -> Option<NodeHandle>;
    /// The parent on the event path: a slotted node's slot, a root's host, else the parent
    /// (`None` for a light child of a host that no slot takes).
    #[cfg(feature = "shadow-dom")]
    fn composed_parent(&mut self, node: NodeHandle) -> Option<NodeHandle>;
    /// `assignedNodes({ flatten })` of a slot (empty for a node that is no slot).
    #[cfg(feature = "shadow-dom")]
    fn assigned_nodes(&mut self, slot: NodeHandle, flatten: bool) -> Vec<NodeHandle>;
    /// The slot a node is assigned to.
    #[cfg(feature = "shadow-dom")]
    fn assigned_slot(&mut self, node: NodeHandle) -> Option<NodeHandle>;
    /// Slots whose assigned nodes changed since the last call, for `slotchange`.
    #[cfg(feature = "shadow-dom")]
    fn take_slot_changes(&mut self) -> Vec<NodeHandle>;
    /// A new empty constructed stylesheet. `HeapExhausted` past the page's room or the
    /// engine's limit on sheets.
    #[cfg(feature = "shadow-dom")]
    fn sheet_new(&mut self) -> Result<SheetHandle, DomError>;
    /// Replace a sheet's rules (`replaceSync`); every scope that adopted it sees them.
    /// `NotFound` for a released sheet.
    #[cfg(feature = "shadow-dom")]
    fn sheet_replace(&mut self, sheet: SheetHandle, css: &str) -> Result<(), DomError>;
    /// A sheet's rules, each serialized from the parsed sheet (`cssRules[i].cssText`), so the
    /// host keeps no copy of the text. `NotFound` for a released sheet.
    #[cfg(feature = "shadow-dom")]
    fn sheet_rules(&mut self, sheet: SheetHandle) -> Result<Vec<String>, DomError>;
    /// Drop the host's handle: the engine frees the sheet once no scope adopts it.
    #[cfg(feature = "shadow-dom")]
    fn sheet_release(&mut self, sheet: SheetHandle);
    /// Set the adopted sheets of the document or of a shadow root (`adoptedStyleSheets`), in
    /// order; they cascade after the scope's own `<style>` sheets. `Hierarchy` if `scope` is
    /// neither, `NotFound` for a released sheet.
    #[cfg(feature = "shadow-dom")]
    fn adopt_sheets(&mut self, scope: NodeHandle, sheets: &[SheetHandle]) -> Result<(), DomError>;
    /// Mark a custom element defined or not (`:defined`).
    #[cfg(feature = "shadow-dom")]
    fn set_defined(&mut self, node: NodeHandle, defined: bool);
    /// Set or clear a custom state (`:state(name)`, `ElementInternals.states`).
    #[cfg(feature = "shadow-dom")]
    fn set_custom_state(&mut self, node: NodeHandle, name: &str, on: bool);

    // ---- mutation records ----
    /// Starts or stops recording the changes the facade's writes make (`MutationObserver`),
    /// and returns whether it was recording. Off, a write pays one flag check. Changes the
    /// engine makes itself (the network parser, a user's typing) are not recorded. Writes of a
    /// detached tree are (the host matches them to what it observes). The default does not
    /// record.
    fn record_mutations(&mut self, _on: bool) -> bool {
        false
    }
    /// The records since the last call, and how many were dropped at the log's cap.
    fn take_mutations(&mut self) -> Mutations {
        Mutations::default()
    }
}
