//! The tree scan that finds a page's scripts.

use super::*;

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

/// The document in tree order, skipping `<noscript>` (only text where scripts may run, and
/// markup that never runs where they may not). `f` returns false to stop.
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
