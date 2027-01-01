//! The [`Dom`] facade over Blitz's `DocumentMutator`, with the parse bounds it applies.

use super::*;
use crate::script::{CssRule, Mutation, Mutations};

fn qual(name: &str) -> QualName {
    QualName::new(None, ns!(), LocalName::from(name))
}

/// An attribute's qualified name: the parser keeps a foreign one's prefix (`xlink:href`)
/// apart from its local name.
fn qualified(a: &blitz_dom::node::Attribute) -> String {
    match &a.name.prefix {
        Some(p) => format!("{p}:{}", a.name.local),
        None => a.name.local.to_string(),
    }
}

/// Whether `a` is called `name`, as [`qualified`] but without the string.
fn is_named(a: &blitz_dom::node::Attribute, name: &str) -> bool {
    match &a.name.prefix {
        None => *a.name.local == *name,
        Some(p) => {
            name.len() == p.len() + 1 + a.name.local.len()
                && name.starts_with(&**p)
                && name[p.len()..].starts_with(':')
                && name.ends_with(&*a.name.local)
        }
    }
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

/// What `quiet_detached` does for the sheets, over the whole document: whatever turned a
/// detached owner's sheet back on (the CSSOM's `disabled`), it is off again before the
/// next restyle. A sheet is only ever on while its owner is in the page.
pub(crate) fn disable_detached_sheets(doc: &mut BaseDocument) {
    let on = |doc: &BaseDocument, i: NodeId| {
        doc.get_node(i).is_some_and(|n| !n.flags.is_in_document()) && !doc.stylesheet_disabled(i)
    };
    if !doc.stylesheet_owner_nodes().any(|i| on(doc, i)) {
        return;
    }
    let ids: Vec<NodeId> = doc
        .stylesheet_owner_nodes()
        .filter(|&i| on(doc, i))
        .collect();
    for i in ids {
        doc.set_stylesheet_disabled(i, true);
    }
}

/// Whether `n` does not part the text around it: a comment, or an element not shown.
fn is_quiet(n: &Node) -> bool {
    matches!(n.data, NodeData::Comment { .. }) || (n.is_element() && cost::not_shown(n))
}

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

/// The facade over one document, for one host call.
pub(crate) struct DomFacade<'a> {
    pub doc: &'a mut BaseDocument,
    pub st: &'a mut DomState,
    /// Blitz's queue of subresource loads, for the ones a parse of detached content queues.
    pub loads: &'a crate::engine::Queue,
}

impl DomFacade<'_> {
    /// The name a write to attribute `name` uses: that of the one already there (a parsed
    /// `xlink:href` keeps its prefix and namespace apart), else a plain one.
    fn attr_qual(&self, node: NodeHandle, name: &str) -> QualName {
        let found = self.element(node).and_then(Node::attrs);
        found
            .and_then(|a| a.iter().find(|a| is_named(a, name)))
            .map_or_else(|| qual(name), |a| a.name.clone())
    }

    pub(super) fn node(&self, h: NodeHandle) -> Option<&Node> {
        let node = self.doc.get_node(id_of(h))?;
        kind_of(node).map(|_| node)
    }

    /// Restyle if styles may be stale, as the engine does before a layout (`Engine::resolve`) and
    /// with its guards. Layout is not run, and the damage of the restyle stays on the nodes for
    /// the next frame: Stylo adds the damage of each restyle to what is there.
    pub(super) fn flush_style(&mut self) {
        if !self.st.style_stale
            || self.doc.has_pending_critical_resources()
            || self.doc.root_node().first_element_child().is_none()
        {
            return;
        }
        self.st.style_stale = false;
        disable_detached_sheets(self.doc);
        let now = self.st.now_ms as f64 / 1000.0;
        timed(phase::Phase::Style, || self.doc.resolve_stylist(now));
    }

    /// An element: a shadow root is a fragment, not an element.
    pub(super) fn element(&self, h: NodeHandle) -> Option<&Node> {
        self.node(h)
            .filter(|n| n.is_element() && !n.is_shadow_root())
    }

    pub(super) fn connected(&self, id: NodeId) -> bool {
        self.doc
            .get_node(id)
            .is_some_and(|n| n.flags.is_in_document())
    }

    /// `DomState::sync`, recounting first when the JS limit would fall below what the scripts
    /// hold and their slack.
    pub(super) fn sync(&mut self) {
        #[cfg(feature = "shadow-dom")]
        self.sync_shadow_styles();
        self.st.sync();
        if self.st.meter.limit() < self.st.claim(self.st.meter.used()) {
            self.settle();
        }
    }

    /// Log a refused write, the first of its kind on this page, and give the error.
    pub(super) fn refuse(&self, kind: Refusal, detail: String) -> DomError {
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
    pub(super) fn exhausted(&self) -> DomError {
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

    pub(super) fn check_len(&self, s: &str) -> Result<(), DomError> {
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

    /// Detach `id` from its parent, moving its charge.
    fn detach_id(&mut self, id: NodeId) {
        let Some(node) = self.doc.get_node(id) else {
            return;
        };
        if node.parent.is_none() || node.is_shadow_root() {
            return;
        }
        let (was, cost, written) = self.measure(id);
        let old_parent = node.parent.filter(|_| !was);
        // A `<style>` that loses a text child holds a smaller sheet.
        let style = (node.parent)
            .filter(|&p| node.text_data().is_some() && style_text(self.doc, p).is_some());
        // Text on both sides becomes adjacent: the next check charges the second.
        let gap = self.gap_unit(id);
        if let Some(p) = node.parent.filter(|_| self.connected(id)) {
            self.st.bound.remove(self.doc, p, id);
        }
        self.quietly(|s| {
            s.doc.mutate().remove_node(id);
            ((), old_parent.into_iter().collect())
        });
        self.st.fresh += gap;
        // `moved` adds it when it was connected.
        if !was {
            self.st.roots.push(id);
        }
        self.moved(id, was, cost, written);
        if let Some(p) = style {
            self.style_repriced(p);
        }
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
        let is_comment = |id: NodeId| self.doc.get_node(id).is_some_and(is_quiet);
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
                (!is_quiet(n)).then_some(n)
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

    /// The siblings of `id` in its parent (`None` for a node without one).
    fn siblings_of(&self, id: NodeId) -> (Option<NodeHandle>, Option<NodeHandle>) {
        let Some(p) = self.doc.get_node(id).and_then(|n| n.parent) else {
            return (None, None);
        };
        let Some(kids) = self.doc.get_node(p).map(|p| &p.children) else {
            return (None, None);
        };
        let Some(i) = kids.iter().position(|&c| c == id) else {
            return (None, None);
        };
        let at = |j: Option<usize>| j.and_then(|j| kids.get(j)).copied().map(handle);
        (at(i.checked_sub(1)), at(Some(i + 1)))
    }

    /// The record of taking `id` out of its parent, made before it goes.
    fn removal_of(&self, id: NodeId) -> Option<Mutation> {
        let n = self.doc.get_node(id)?;
        if n.is_shadow_root() {
            return None;
        }
        let (previous_sibling, next_sibling) = self.siblings_of(id);
        Some(Mutation::ChildList {
            target: handle(n.parent?),
            added: Vec::new(),
            removed: vec![handle(id)],
            previous_sibling,
            next_sibling,
        })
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
        // The sheets of `<style>`s it makes, connected or not (`styles.rs`): the element's own
        // text, or those the markup holds; none in a template's content, which is inert.
        let style_plan = match style_text(self.doc, id) {
            Some(_) => self.style_room(vec![StyleWrite {
                id,
                at: id,
                css: html.to_owned(),
            }])?,
            None => Vec::new(),
        };
        // As `style_room` charges them: the sheet, a shadow sheet's use and a new list's
        // cascade data.
        let sheets: usize = match style_plan.is_empty() {
            true => self.style_growth_new(id, style_blocks(html)),
            false => 0,
        };
        self.room_for_nodes(
            nodes,
            nodes * cost::detached_unit() + 2 * html.len() + sheets,
        )?;
        let detached = !self.connected(id);
        let before = self.doc.get_node(id).map_or(0, |n| n.children.len());
        let (new, ids) = self.quietly(|s| {
            {
                let mut m = s.doc.mutate();
                blitz_html::DocumentHtmlParser::parse_inner_html_into_mutator(&mut m, id, html);
            }
            s.st.tree += 1;
            let new: Vec<NodeId> = s
                .doc
                .get_node(id)
                .map(|n| n.children[before..].to_vec())
                .unwrap_or_default();
            let mut ids = Vec::new();
            for &c in &new {
                subtree_ids(s.doc, c, &mut ids);
            }
            // Blitz parses a fragment under the document, so it queued the loads of what it
            // parsed; detached nodes load nothing (their handlers end in an error), and their
            // `<style>`s style nothing.
            let touched = if detached {
                [&ids[..], &[id]].concat()
            } else {
                Vec::new()
            };
            ((new, ids), touched)
        });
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
        self.style_charged(style_plan);
        if sheets > 0 {
            let plan = (self.styles_in(&new, id).into_iter())
                .map(|w| {
                    let (key, cost, uses) = sheet_at(self.doc, w.at, &w.css);
                    (w.id, key, cost, uses)
                })
                .collect();
            self.style_charged(plan);
        }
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

    /// Blitz registers a `<style>` whenever its text or children change, in the document or
    /// not (its mutator records the element), and fetches the fonts the sheet names. A detached
    /// one must neither style the page nor load: disable the sheets of the detached `<style>`
    /// elements among `touched` (moving one into the page makes a fresh sheet) and fail the loads
    /// queued since `queued`. Call it after a change whose target is detached.
    fn quiet_detached(&mut self, touched: &[NodeId], queued: usize) {
        self.disable_detached_style_sheets(touched);
        let loads: Vec<_> = lock(self.loads).drain(queued..).collect();
        for (request, handler) in loads {
            handler.error(request.url.to_string(), "detached".into());
        }
    }

    /// Run a write, which returns its result and the detached nodes it touched (none when its
    /// target is connected, whose loads are real), then `quiet_detached` them.
    fn quietly<R>(&mut self, write: impl FnOnce(&mut Self) -> (R, Vec<NodeId>)) -> R {
        let queued = lock(self.loads).len();
        let (r, touched) = write(self);
        if !touched.is_empty() {
            self.quiet_detached(&touched, queued);
        }
        r
    }

    /// The sheet half of `quiet_detached`, for a change whose queued loads are not all
    /// detached ones (a node moves out of a detached `<style>` into the page).
    fn disable_detached_style_sheets(&mut self, touched: &[NodeId]) {
        for &i in touched {
            let Some(n) = self.doc.get_node(i) else {
                continue;
            };
            let style = n
                .element_data()
                .is_some_and(|e| e.name.local == local_name!("style"));
            if style && !n.flags.is_in_document() && self.doc.node_has_stylesheet(i) {
                self.doc.set_stylesheet_disabled(i, true);
            }
        }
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
            let copy = self.quietly(|s| {
                let copy = s.doc.mutate().deep_clone_node(shared);
                let mut copied = Vec::new();
                subtree_ids(s.doc, copy, &mut copied);
                (copy, copied)
            });
            self.created(copy);
            self.st.contents.insert(copy, id);
            self.own_contents(copy);
            if let Some(e) = self.doc.get_node_mut(id).and_then(|n| n.element_data_mut()) {
                e.template_contents = Some(copy);
            }
        }
    }

    fn set_text_in(&mut self, node: NodeHandle, text: &str) -> Result<(), DomError> {
        self.check_len(text)?;
        let Some(n) = self.node(node) else {
            return Ok(());
        };
        let id = id_of(node);
        // A `<style>`'s sheet follows its text: the element's own, or its text child's.
        let style = match &n.data {
            NodeData::Text(_) => n
                .parent
                .and_then(|p| Some((p, self.style_text_with(p, Some(id), text)?))),
            NodeData::Element(_) => style_text(self.doc, id).map(|_| (id, text.to_owned())),
            _ => None,
        };
        let plan = self.style_room(
            style
                .into_iter()
                .map(|(id, css)| StyleWrite { id, at: id, css })
                .collect(),
        )?;
        let Some(n) = self.node(node) else {
            return Ok(());
        };
        match &n.data {
            NodeData::Text(t) => {
                let was = self.st.recording.then(|| t.content.clone());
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
                if let Some(old_value) = was {
                    self.st.record(Mutation::CharacterData {
                        target: node,
                        old_value,
                    });
                }
            }
            NodeData::Comment { contents } => {
                let was = self.st.recording.then(|| contents.clone());
                let old = contents.len();
                self.charge_written(id, old, text.len())?;
                self.doc.mutate().set_node_text(id, text);
                if let Some(old_value) = was {
                    self.st.record(Mutation::CharacterData {
                        target: node,
                        old_value,
                    });
                }
            }
            NodeData::Element(_) => {
                // All or nothing: the new text node is made and its charge found room for,
                // beside the children (alive until it is in), before they go.
                let kids: Vec<NodeId> = n.children.to_vec();
                let connected = n.flags.is_in_document();
                let removed: Vec<NodeHandle> = match self.st.recording {
                    true => kids.iter().map(|&k| handle(k)).collect(),
                    false => Vec::new(),
                };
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
                if self.st.recording && (t.is_some() || !removed.is_empty()) {
                    self.st.record(Mutation::ChildList {
                        target: node,
                        added: t.map(handle).into_iter().collect(),
                        removed,
                        previous_sibling: None,
                        next_sibling: None,
                    });
                }
            }
            _ => {}
        }
        self.style_charged(plan);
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

    fn insert_before_in(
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
        // A node that has a parent leaves it first (a fragment's children leave it unrecorded).
        let removal = (self.st.recording && nk != Some(NodeKind::Fragment))
            .then(|| self.removal_of(nid))
            .flatten();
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
        // Sheets: text that goes into a `<style>` (a text node, or a fragment's), and the
        // `<style>`s that move, priced where they go (a page's or a shadow tree's sheet).
        let mut styles = Vec::new();
        let added: String = (moving.iter())
            .filter_map(|&c| self.doc.get_node(c).and_then(Node::text_data))
            .map(|t| t.content.to_string())
            .collect();
        if !added.is_empty()
            && let Some(css) = self.style_text_with(pid, None, &added)
        {
            styles.push(StyleWrite {
                id: pid,
                at: pid,
                css,
            });
        }
        styles.extend(self.styles_in(&moving, pid));
        let plan = self.style_room(styles)?;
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
        self.style_charged(plan);
        if self.st.recording
            && let (Some(&first), Some(&last)) = (moving.first(), moving.last())
        {
            if let Some(r) = removal {
                self.st.record(r);
            }
            let added = moving.iter().map(|&c| handle(c)).collect();
            self.st.record(Mutation::ChildList {
                target: parent,
                added,
                removed: Vec::new(),
                previous_sibling: self.siblings_of(first).0,
                next_sibling: self.siblings_of(last).1,
            });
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
        let peers = radio_peers(self.doc, id);
        for p in peers.into_iter().filter(|&p| p != id) {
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
        let a = self.element(node)?.attrs()?;
        a.iter()
            .find(|a| is_named(a, name))
            .map(|a| a.value.clone())
    }

    fn attrs(&self, node: NodeHandle) -> Vec<(String, String)> {
        self.element(node)
            .and_then(Node::attrs)
            .map_or(Vec::new(), |a| {
                a.iter().map(|a| (qualified(a), a.value.clone())).collect()
            })
    }

    fn attr_count(&self, node: NodeHandle) -> usize {
        self.element(node)
            .and_then(Node::attrs)
            .map_or(0, <[_]>::len)
    }

    fn attr_at(&self, node: NodeHandle, i: usize) -> Option<(String, String)> {
        let a = self.element(node)?.attrs()?.get(i)?;
        Some((qualified(a), a.value.clone()))
    }

    fn set_attr(&mut self, node: NodeHandle, name: &str, value: &str) -> Result<(), DomError> {
        self.check_len(value)?;
        if self.element(node).is_none() || name.is_empty() {
            return Ok(());
        }
        let id = id_of(node);
        let was = self.st.recording.then(|| self.attr(node, name));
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
        let q = self.attr_qual(node, name);
        self.doc.mutate().set_attribute(id, q, value);
        if let Some(old_value) = was {
            self.st.record(Mutation::Attributes {
                target: node,
                name: name.to_owned(),
                old_value,
            });
        }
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
        let q = self.attr_qual(node, name);
        self.doc.mutate().clear_attribute(id, q);
        if self.st.recording {
            self.st.record(Mutation::Attributes {
                target: node,
                name: name.to_owned(),
                old_value: Some(old),
            });
        }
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
        // Blitz builds a cloned `<style>`'s sheet (and turns it off): a sheet of its own each.
        let sheets: Vec<String> = match deep {
            true => (self.styles_in(&[id], id).into_iter())
                .map(|w| w.css)
                .collect(),
            false => Vec::new(),
        };
        let sheet_bytes: usize = (sheets.iter())
            .map(|css| cost::style_sheet_cost(css.as_bytes()))
            .sum();
        self.room_for_nodes(nodes, cost + sheet_bytes)?;
        // Blitz registers a cloned `<style>` as it builds it.
        let new = self.quietly(|s| {
            let n = s.doc.get_node(id).expect("checked above");
            let new = match (&n.data, deep) {
                (_, true) => s.doc.mutate().deep_clone_node(id),
                (NodeData::Element(e), false) => {
                    let (name, attrs) = (e.name.clone(), e.attrs().to_vec());
                    s.doc.mutate().create_element(name, attrs)
                }
                (NodeData::Text(t), false) => {
                    let text = t.content.clone();
                    s.doc.mutate().create_text_node(&text)
                }
                (NodeData::Comment { contents }, false) => {
                    let text = contents.clone();
                    s.doc.mutate().create_comment_node(&text)
                }
                _ => return (Err(DomError::Hierarchy), Vec::new()),
            };
            // A deep clone copies the flags too; the clone is detached.
            let mut ids = Vec::new();
            subtree_ids(s.doc, new, &mut ids);
            for &i in &ids {
                if let Some(n) = s.doc.get_node_mut(i) {
                    n.flags
                        .set(blitz_dom::node::NodeFlags::IS_IN_DOCUMENT, false);
                }
            }
            (Ok(new), ids)
        })?;
        if let Some(n) = self.doc.get_node_mut(new) {
            n.parent = None;
        }
        self.created(new);
        if deep {
            self.own_contents(new);
        }
        if sheet_bytes > 0 {
            let plan = (self.styles_in(&[new], new).into_iter())
                .map(|w| {
                    let (key, cost, uses) = sheet_at(self.doc, w.at, &w.css);
                    (w.id, key, cost, uses)
                })
                .collect();
            self.style_charged(plan);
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
        if self.connected(id_of(parent)) {
            // A node leaving a detached `<style>` makes Blitz register it again.
            let from = self.node(node).and_then(|n| n.parent);
            let r = self.insert_before_in(parent, node, before);
            if let Some(from) = from {
                self.disable_detached_style_sheets(&[from]);
            }
            return r;
        }
        // Into detached content: a `<style>` that gains or loses children there styles nothing.
        let mut touched = vec![id_of(parent)];
        touched.extend(self.node(node).and_then(|n| n.parent));
        self.quietly(|s| (s.insert_before_in(parent, node, before), touched))
    }

    fn detach(&mut self, node: NodeHandle) {
        if self.node(node).is_none() {
            return;
        }
        let id = id_of(node);
        let removal = self.st.recording.then(|| self.removal_of(id)).flatten();
        self.detach_id(id);
        if let Some(r) = removal
            && self.doc.get_node(id).is_some_and(|n| n.parent.is_none())
        {
            self.st.record(r);
        }
    }

    fn set_text(&mut self, node: NodeHandle, text: &str) -> Result<(), DomError> {
        let target = self
            .node(node)
            .map(|n| (n.parent, n.flags.is_in_document()));
        let touched: Vec<NodeId> = match target {
            Some((parent, false)) => [Some(id_of(node)), parent].into_iter().flatten().collect(),
            _ => Vec::new(),
        };
        self.quietly(|s| (s.set_text_in(node, text), touched))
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
            let touched = if self.connected(id) { vec![] } else { vec![id] };
            self.quietly(|s| {
                s.doc.mutate().append_children(id, &old);
                ((), touched)
            });
            if self.st.settled_at == settled {
                (self.st.detached, self.st.written_connected, self.st.fresh) = before;
                self.sync();
            } else {
                self.st.changes += 1;
                self.settle();
            }
            return Err(e);
        }
        if self.st.recording {
            let added: Vec<NodeHandle> = self
                .doc
                .get_node(id)
                .map(|n| n.children.iter().map(|&c| handle(c)).collect())
                .unwrap_or_default();
            if !added.is_empty() || !old.is_empty() {
                self.st.record(Mutation::ChildList {
                    target: node,
                    added,
                    removed: old.iter().map(|&c| handle(c)).collect(),
                    previous_sibling: None,
                    next_sibling: None,
                });
            }
        }
        Ok(())
    }

    fn budget_epoch(&self) -> Option<u64> {
        Some(self.st.changes + self.st.frees)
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

    fn set_style_property(&mut self, node: NodeHandle, name: &str, value: &str, important: bool) {
        let bytes = name.len() + value.len();
        if self.element(node).is_none()
            || bytes > self.st.script_bytes
            || self.room_for(2 * bytes).is_err()
        {
            return;
        }
        let before = self.style_text(node);
        let was = self.st.recording.then(|| self.attr(node, "style"));
        self.doc
            .mutate()
            .set_style_property_with_priority(id_of(node), name, value, important);
        self.style_written(node, &before, was);
    }

    fn set_internal_style_property(&mut self, node: NodeHandle, name: &str, value: &str) {
        if self.element(node).is_some() {
            self.doc
                .mutate()
                .set_style_property(id_of(node), name, value);
            self.st.touch();
        }
    }

    fn remove_style_property(&mut self, node: NodeHandle, name: &str) {
        if self.element(node).is_none() {
            return;
        }
        let before = self.style_text(node);
        let was = self.st.recording.then(|| self.attr(node, "style"));
        self.doc.mutate().remove_style_property(id_of(node), name);
        self.style_written(node, &before, was);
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
        // The value is not the attribute, as far as observers go.
        let recording = std::mem::replace(&mut self.st.recording, false);
        let r = self.set_attr(node, "value", value);
        self.st.recording = recording;
        r?;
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

    fn submit_form(
        &mut self,
        form: NodeHandle,
        submitter: Option<NodeHandle>,
    ) -> Result<(), DomError> {
        let is_form = self
            .element(form)
            .and_then(Node::element_data)
            .is_some_and(|el| el.name.local == blitz_dom::local_name!("form"));
        if !is_form {
            return Err(DomError::NotFound);
        }
        let submitter = submitter.filter(|&s| self.element(s).is_some());
        self.doc
            .submit_form(id_of(form), id_of(submitter.unwrap_or(form)));
        Ok(())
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

    fn cssom_sheets(&self) -> Vec<NodeHandle> {
        self.cssom_sheets()
    }

    fn cssom_has_sheet(&self, owner: NodeHandle) -> bool {
        self.cssom_has_sheet(owner)
    }

    fn cssom_disabled(&self, owner: NodeHandle) -> bool {
        self.cssom_disabled(owner)
    }

    fn cssom_set_disabled(&mut self, owner: NodeHandle, disabled: bool) {
        self.cssom_set_disabled(owner, disabled)
    }

    fn cssom_rule_count(&self, owner: NodeHandle, path: &[usize]) -> Option<usize> {
        self.cssom_rule_count(owner, path)
    }

    fn cssom_rule(&self, owner: NodeHandle, path: &[usize]) -> Option<CssRule> {
        self.cssom_rule(owner, path)
    }

    fn cssom_rule_id(
        &mut self,
        owner: NodeHandle,
        path: &[usize],
    ) -> Result<Option<u64>, DomError> {
        self.cssom_rule_id(owner, path)
    }

    fn cssom_rule_path(&mut self, owner: NodeHandle, rule: u64) -> Option<Vec<usize>> {
        self.cssom_rule_path(owner, rule)
    }

    fn cssom_insert_rule(
        &mut self,
        owner: NodeHandle,
        path: &[usize],
        rule: &str,
        index: usize,
    ) -> Result<usize, DomError> {
        self.cssom_insert_rule(owner, path, rule, index)
    }

    fn cssom_delete_rule(
        &mut self,
        owner: NodeHandle,
        path: &[usize],
        index: usize,
    ) -> Result<(), DomError> {
        self.cssom_delete_rule(owner, path, index)
    }

    fn cssom_style_text(&self, owner: NodeHandle, path: &[usize]) -> Option<String> {
        self.cssom_style_text(owner, path)
    }

    fn cssom_style_names(&self, owner: NodeHandle, path: &[usize]) -> Option<Vec<String>> {
        self.cssom_style_names(owner, path)
    }

    fn cssom_style_get(
        &self,
        owner: NodeHandle,
        path: &[usize],
        property: &str,
    ) -> Option<(String, bool)> {
        self.cssom_style_get(owner, path, property)
    }

    fn cssom_style_set(
        &mut self,
        owner: NodeHandle,
        path: &[usize],
        property: &str,
        value: &str,
        important: bool,
    ) -> Result<(), DomError> {
        self.cssom_style_set(owner, path, property, value, important)
    }

    fn cssom_style_set_text(
        &mut self,
        owner: NodeHandle,
        path: &[usize],
        css: &str,
    ) -> Result<(), DomError> {
        self.cssom_style_set_text(owner, path, css)
    }

    fn cssom_property_known(&self, property: &str) -> bool {
        self.cssom_property_known(property)
    }

    fn cssom_style_remove(
        &mut self,
        owner: NodeHandle,
        path: &[usize],
        property: &str,
    ) -> Result<String, DomError> {
        self.cssom_style_remove(owner, path, property)
    }

    #[cfg(feature = "shadow-dom")]
    fn attach_shadow(&mut self, host: NodeHandle, open: bool) -> Result<NodeHandle, DomError> {
        self.attach_shadow(host, open)
    }

    #[cfg(feature = "shadow-dom")]
    fn shadow_root(&self, host: NodeHandle) -> Option<NodeHandle> {
        self.shadow_root(host)
    }

    #[cfg(feature = "shadow-dom")]
    fn shadow_host(&self, root: NodeHandle) -> Option<NodeHandle> {
        self.shadow_host(root)
    }

    #[cfg(feature = "shadow-dom")]
    fn composed_parent(&mut self, node: NodeHandle) -> Option<NodeHandle> {
        self.composed_parent(node)
    }

    #[cfg(feature = "shadow-dom")]
    fn assigned_nodes(&mut self, slot: NodeHandle, flatten: bool) -> Vec<NodeHandle> {
        self.assigned_nodes(slot, flatten)
    }

    #[cfg(feature = "shadow-dom")]
    fn assigned_slot(&mut self, node: NodeHandle) -> Option<NodeHandle> {
        self.assigned_slot(node)
    }

    #[cfg(feature = "shadow-dom")]
    fn take_slot_changes(&mut self) -> Vec<NodeHandle> {
        self.take_slot_changes()
    }

    #[cfg(feature = "shadow-dom")]
    fn sheet_new(&mut self) -> Result<SheetHandle, DomError> {
        self.sheet_new()
    }

    #[cfg(feature = "shadow-dom")]
    fn sheet_replace(&mut self, sheet: SheetHandle, css: &str) -> Result<(), DomError> {
        self.sheet_replace(sheet, css)
    }

    #[cfg(feature = "shadow-dom")]
    fn sheet_rules(&mut self, sheet: SheetHandle) -> Result<Vec<String>, DomError> {
        self.sheet_rules(sheet)
    }

    #[cfg(feature = "shadow-dom")]
    fn sheet_release(&mut self, sheet: SheetHandle) {
        self.sheet_release(sheet)
    }

    #[cfg(feature = "shadow-dom")]
    fn adopt_sheets(&mut self, scope: NodeHandle, sheets: &[SheetHandle]) -> Result<(), DomError> {
        self.adopt_sheets(scope, sheets)
    }

    #[cfg(feature = "shadow-dom")]
    fn set_defined(&mut self, node: NodeHandle, defined: bool) {
        self.set_defined(node, defined)
    }

    #[cfg(feature = "shadow-dom")]
    fn set_custom_state(&mut self, node: NodeHandle, name: &str, on: bool) {
        self.set_custom_state(node, name, on)
    }

    fn record_mutations(&mut self, on: bool) -> bool {
        std::mem::replace(&mut self.st.recording, on)
    }

    fn take_mutations(&mut self) -> Mutations {
        self.st.mutation_bytes = 0;
        Mutations {
            records: std::mem::take(&mut self.st.mutations),
            dropped: std::mem::take(&mut self.st.mutations_dropped),
        }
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

#[cfg(test)]
thread_local! {
    /// Recounts taken on this thread, for tests.
    pub(crate) static RECOUNTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl DomFacade<'_> {
    /// After a write to the inline style's declarations (`before` is their text): if they
    /// changed, the `style` attribute takes their text (CSSOM's "update style attribute"; the
    /// engine updates only the block) and the change is logged with the attribute's old value;
    /// the change is charged by the serialised length either way. The charge's room was checked
    /// against the property's bytes.
    fn style_written(&mut self, node: NodeHandle, before: &str, was: Option<Option<String>>) {
        let after = self.style_text(node);
        let id = id_of(node);
        let changed = after != before;
        if changed {
            let growth = match self.attr(node, "style") {
                None if !self.connected(id) => self.node(node).map_or(0, cost::attr_growth),
                _ => 0,
            };
            // The block has the declarations: the engine sets only the attribute's text, with
            // the invalidation of an attribute write (`[style*=..]` rules).
            self.doc.mutate().set_style_attribute_text(id, &after);
            if growth > 0 {
                self.st.detached += growth;
                self.sync();
            }
        }
        let room = std::mem::replace(&mut self.st.room, usize::MAX);
        let _ = self.charge_written(id, before.len(), after.len());
        self.st.room = room;
        self.st.touch();
        if changed && let Some(old_value) = was {
            self.st.record(Mutation::Attributes {
                target: node,
                name: "style".to_owned(),
                old_value,
            });
        }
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

/// The texts of the `<style>` elements in `html` (up to the next `</style`, any case).
fn style_blocks(html: &str) -> impl Iterator<Item = &str> {
    let lower = html.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(i) = lower[at..].find("<style") {
        let open = at + i;
        let Some(gt) = lower[open..].find('>') else {
            break;
        };
        let body = open + gt + 1;
        let end = lower[body..]
            .find("</style")
            .map_or(html.len(), |e| body + e);
        out.push((body, end));
        at = end;
    }
    out.into_iter().map(move |(a, b)| &html[a..b])
}
