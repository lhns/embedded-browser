//! Page and DOM state: the host's streams, script slots, the charge and room, and the recount.

use super::*;
use crate::script::Mutation;

/// The host's open streams with their kind (`true`: a WebSocket). A handful at most, so a list
/// (smaller than a hash map).
#[derive(Default)]
pub(crate) struct Streams(pub(super) Vec<(ReqId, bool)>);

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

/// Most records the facade keeps for the host to take, and the most bytes of old values in them.
const MAX_MUTATIONS: usize = 16_384;
const MAX_MUTATION_BYTES: usize = 1 << 20;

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
    /// What `insertRule` into `<style>` and `<link>` sheets charged, by owner (`cssom_bytes` is
    /// their sum): the rules' text and their share of the cascade data. A `deleteRule` gives
    /// back what the rule would have been charged; the owner's share goes when it does.
    pub cssom: std::collections::BTreeMap<NodeId, CssomPool>,
    pub cssom_bytes: usize,
    /// Writes the facade refused on this page, for the log (see [`Refusals`]).
    pub refusals: std::cell::RefCell<Refusals>,
    /// Whether writes are recorded for `MutationObserver` (`Dom::record_mutations`), and the
    /// records the host has not taken yet. Drained after each bound call, so this holds one
    /// call's records; the caps bound a page that writes without the host draining.
    pub recording: bool,
    pub mutations: Vec<Mutation>,
    /// Bytes of old values in `mutations`, and the records dropped at a cap since the last take.
    pub mutation_bytes: usize,
    pub mutations_dropped: usize,
}

/// What the CSSOM writes into one owner's sheet are charged (`DomState::cssom`), and the
/// engine's `stylesheet_generation` they were last checked against.
pub(crate) struct CssomPool {
    pub bytes: usize,
    pub generation: u64,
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
pub(super) enum Refusal {
    Heap = 1,
    Slots = 2,
    Parse = 4,
    Length = 8,
    Styles = 16,
}

/// The refused writes' log lines, not yet taken by the core, and the kinds already logged.
#[derive(Default)]
pub(crate) struct Refusals {
    pub(super) seen: u8,
    pub(super) lines: Vec<crate::script::LogLine>,
    /// The kind of the last refusal, if it logged a line (`Dom::withdraw_refusal`).
    pub(super) last: Option<u8>,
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
        } + self.cssom_bytes;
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

    pub(super) fn crossed(&self, len: usize) {
        if len > self.crossing.get() {
            self.crossing.set(len.min(self.script_bytes));
        }
    }

    /// Whether `extra` more bytes of charge fit beside the scripts' claim.
    pub(super) fn fits(&self, extra: usize) -> bool {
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
        self.cssom.retain(|&id, _| doc.node_has_stylesheet(id));
        let owners: Vec<NodeId> = self.cssom.keys().copied().collect();
        for id in owners {
            self.cssom_settle(doc, id);
        }
        self.cssom_bytes = self.cssom.values().map(|p| p.bytes).sum();
    }

    /// If the sheets changed since `id`'s pool was checked (its `<style>` got new text, which
    /// replaces the sheet), the pool is no more than what the sheet's rules would be charged.
    pub fn cssom_settle(&mut self, doc: &BaseDocument, id: NodeId) {
        let generation = doc.stylesheet_generation();
        let Some(pool) = self.cssom.get_mut(&id) else {
            return;
        };
        if pool.generation == generation {
            return;
        }
        pool.generation = generation;
        let rules = doc.stylesheet_rule_count(id, &[]).unwrap_or(0);
        let held: usize = (0..rules)
            .filter_map(|i| doc.stylesheet_rule_info(id, &[i]))
            .map(|r| cost::cssom_rule_cost(&r.css_text))
            .sum();
        if pool.bytes > held {
            self.cssom_bytes = self.cssom_bytes.saturating_sub(pool.bytes - held);
            pool.bytes = held;
        }
    }

    /// Move `id`'s pool from `old` bytes to `new` (it never goes below nothing).
    pub fn cssom_adjust(&mut self, doc: &BaseDocument, id: NodeId, old: usize, new: usize) {
        let pool = self.cssom.entry(id).or_insert(CssomPool {
            bytes: 0,
            generation: doc.stylesheet_generation(),
        });
        let after = (pool.bytes + new).saturating_sub(old);
        self.cssom_bytes = (self.cssom_bytes + after).saturating_sub(pool.bytes);
        pool.bytes = after;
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

    /// Logs a change for `MutationObserver`, unless the log is at its cap.
    pub fn record(&mut self, m: Mutation) {
        let bytes = match &m {
            Mutation::Attributes {
                name, old_value, ..
            } => name.len() + old_value.as_ref().map_or(0, String::len),
            Mutation::CharacterData { old_value, .. } => old_value.len(),
            Mutation::ChildList { .. } => 0,
        };
        if self.mutations.len() >= MAX_MUTATIONS || self.mutation_bytes + bytes > MAX_MUTATION_BYTES
        {
            self.mutations_dropped += 1;
            return;
        }
        self.mutation_bytes += bytes;
        self.mutations.push(m);
    }

    pub(super) fn note_slot(&mut self, id: NodeId) {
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
    pub(super) fn subtree_written(&self, doc: &BaseDocument, root: NodeId) -> usize {
        if self.written.is_empty() {
            return 0;
        }
        let mut ids = Vec::new();
        subtree_ids(doc, root, &mut ids);
        ids.iter().filter_map(|i| self.written.get(i)).sum()
    }
}
