//! The seams between the DOM bodies and the web-component features (docs/js/j2-design.md
//! section 18): the hooks `dom_api.rs`, `table.rs`, `views.rs` and `attr.rs` call around tree and attribute
//! changes, and the features' row lists. Without the features every hook is an empty inline
//! function and every list is empty, so the default image does not change.
//!
//! - `js-custom-elements` (`custom.rs`): the registry, reactions and `ElementInternals`;
//! - `js-dom-traversal` (`traversal.rs`): `TreeWalker`, `importNode` and the members Lit-style
//!   template code walks with;
//! - `js-shadow-shim` (`shadow.rs`, `scope.rs`): `attachShadow` and sheets, as light DOM;
//! - `js-intl` (`intl.rs`, ADR 0021): the native English `Intl` and the `toLocale*String` family.

use rquickjs::{Ctx, Result};

use super::table::Member;

#[cfg(feature = "js-custom-elements")]
pub(crate) const CUSTOM: &[Member] = super::custom::MEMBERS;
#[cfg(not(feature = "js-custom-elements"))]
pub(crate) const CUSTOM: &[Member] = &[];

#[cfg(feature = "js-dom-traversal")]
pub(crate) const TRAVERSAL: &[Member] = super::traversal::MEMBERS;
#[cfg(not(feature = "js-dom-traversal"))]
pub(crate) const TRAVERSAL: &[Member] = &[];

#[cfg(feature = "js-shadow-shim")]
pub(crate) const SHADOW: &[Member] = super::shadow::MEMBERS;
#[cfg(not(feature = "js-shadow-shim"))]
pub(crate) const SHADOW: &[Member] = &[];

#[cfg(feature = "js-intl")]
pub(crate) const INTL: &[Member] = super::intl::MEMBERS;
#[cfg(not(feature = "js-intl"))]
pub(crate) const INTL: &[Member] = &[];

/// Installs the features' globals and prototype rows (after the base interfaces).
#[allow(unused_variables)]
pub(crate) fn install(ctx: &Ctx, s: &std::rc::Rc<super::Shared>) -> Result<()> {
    #[cfg(any(
        feature = "js-custom-elements",
        feature = "js-dom-traversal",
        feature = "js-shadow-shim"
    ))]
    {
        // A symbol for the hidden state of the features' plain objects.
        let symbol: rquickjs::Value = ctx.globals().get("Symbol")?;
        let undefined = rquickjs::Value::new_undefined(ctx.clone());
        let slot = super::table::call_fn(ctx, &symbol, &undefined, &[])?;
        super::bind::keep(ctx, s, super::bind::Keep::Slot, slot);
    }
    #[cfg(feature = "js-custom-elements")]
    super::custom::install(ctx, s)?;
    #[cfg(feature = "js-dom-traversal")]
    super::traversal::install(ctx, s)?;
    #[cfg(feature = "js-shadow-shim")]
    super::shadow::install(ctx, s)?;
    #[cfg(feature = "js-intl")]
    super::intl::install(ctx, s)?;
    Ok(())
}

// ---- reactions: one choke point in the trampolines ----

/// The reaction queue's length when a bound call starts (`table.rs`).
#[inline(always)]
pub(crate) fn mark() -> usize {
    #[cfg(feature = "js-custom-elements")]
    return super::custom::mark();
    #[cfg(not(feature = "js-custom-elements"))]
    0
}

/// Runs the reactions a bound call queued, before it returns to JS (the spec's
/// `[CEReactions]`). A pending exception of the call is kept across them.
#[inline(always)]
#[allow(unused_variables)]
pub(crate) fn reactions<'js>(
    ctx: &Ctx<'js>,
    mark: usize,
    r: Result<rquickjs::Value<'js>>,
) -> Result<rquickjs::Value<'js>> {
    #[cfg(feature = "js-custom-elements")]
    let r = super::custom::drain_after(ctx, mark, r);
    // Then `slotchange` and the release of collected sheets (the engine's Shadow DOM).
    #[cfg(feature = "js-shadow-dom")]
    let r = super::shadow::checkpoint(ctx, r);
    // And the records of the call's changes, to the observers.
    super::mutation::checkpoint(ctx, r)
}

// ---- tree changes ----

/// The moved nodes, taken before a tree change: for each, whether it was connected and the
/// custom elements of its subtree (held, so a removed one gets its callback even when nothing
/// else reaches it).
#[derive(Default)]
pub(crate) struct Before<'js>(
    #[cfg(feature = "js-custom-elements")] Vec<super::custom::Moved<'js>>,
    std::marker::PhantomData<&'js ()>,
);

/// Notes `nodes` before they move (insert, detach, `innerHTML`'s old children).
#[inline(always)]
#[allow(unused_variables)]
pub(crate) fn before<'js>(
    ctx: &Ctx<'js>,
    s: &std::rc::Rc<super::Shared>,
    nodes: &mut dyn Iterator<Item = embedded_browser::NodeHandle>,
) -> Result<Before<'js>> {
    #[cfg(feature = "js-custom-elements")]
    return super::custom::before(ctx, s, nodes).map(|v| Before(v, std::marker::PhantomData));
    #[cfg(not(feature = "js-custom-elements"))]
    Ok(Before::default())
}

/// After a tree change: `disconnectedCallback` for the custom elements that left the document,
/// then `connectedCallback` or an upgrade for those (and the nodes in `added`) now in it.
#[inline(always)]
#[allow(unused_variables)]
pub(crate) fn after<'js>(
    ctx: &Ctx<'js>,
    s: &std::rc::Rc<super::Shared>,
    before: Before<'js>,
    added: &mut dyn Iterator<Item = embedded_browser::NodeHandle>,
) -> Result<()> {
    #[cfg(feature = "js-custom-elements")]
    return super::custom::after(ctx, s, before.0, &added.collect::<Vec<_>>());
    #[cfg(not(feature = "js-custom-elements"))]
    Ok(())
}

/// [`after`] for `innerHTML` and the like: `parent`'s new children are the added nodes.
#[inline(always)]
#[allow(unused_variables)]
pub(crate) fn after_children<'js>(
    ctx: &Ctx<'js>,
    s: &std::rc::Rc<super::Shared>,
    before: Before<'js>,
    parent: embedded_browser::NodeHandle,
) -> Result<()> {
    #[cfg(feature = "js-custom-elements")]
    if super::custom::active(s) {
        let added = super::bind::cx(ctx, s, |cx| cx.dom.children(parent))?;
        return super::custom::after(ctx, s, before.0, &added);
    }
    Ok(())
}

/// After `cloneNode` or `importNode` made `new` from `src`: a clone of an inert tree (a
/// template's content) stays inert; any other clone upgrades its defined elements, and the
/// shim's containers are taken out of it.
#[inline(always)]
#[allow(unused_variables)]
pub(crate) fn cloned(
    ctx: &Ctx,
    s: &std::rc::Rc<super::Shared>,
    src: embedded_browser::NodeHandle,
    new: Option<embedded_browser::NodeHandle>,
    import: bool,
) -> Result<()> {
    let Some(new) = new else { return Ok(()) };
    #[cfg(all(feature = "js-shadow-shim", not(feature = "js-shadow-dom")))]
    super::shadow::strip(ctx, s, new)?;
    #[cfg(feature = "js-custom-elements")]
    super::custom::cloned(ctx, s, src, new, import)?;
    let _ = new;
    Ok(())
}

/// `document.createElement(tag)` for a defined name: the element its constructor made.
#[inline(always)]
#[allow(unused_variables)]
pub(crate) fn construct<'js>(
    ctx: &Ctx<'js>,
    s: &std::rc::Rc<super::Shared>,
    tag: &str,
) -> Result<Option<rquickjs::Value<'js>>> {
    #[cfg(feature = "js-custom-elements")]
    return super::custom::construct_defined(ctx, s, tag);
    #[cfg(not(feature = "js-custom-elements"))]
    Ok(None)
}

// ---- attributes ----

/// An attribute write to report as `attributeChangedCallback`: the element, the name and the
/// old value, when the element is custom and observes the name.
#[derive(Default)]
pub(crate) struct Watch(#[cfg(feature = "js-custom-elements")] Option<super::custom::AttrNote>);

/// Notes `name` on `node` before a write.
#[inline(always)]
#[allow(unused_variables)]
pub(crate) fn watch(
    ctx: &Ctx,
    s: &std::rc::Rc<super::Shared>,
    node: Option<embedded_browser::NodeHandle>,
    name: &str,
) -> Result<Watch> {
    #[cfg(feature = "js-custom-elements")]
    return Ok(Watch(match node {
        Some(n) => super::custom::watch(ctx, s, n, name)?,
        None => None,
    }));
    #[cfg(not(feature = "js-custom-elements"))]
    Ok(Watch::default())
}

/// [`watch`] for a write on `this`'s node (a table row).
#[inline(always)]
#[allow(unused_variables)]
pub(crate) fn watch_this(ctx: &Ctx, this: &rquickjs::Value, name: &str) -> Result<Watch> {
    #[cfg(feature = "js-custom-elements")]
    return watch(
        ctx,
        &super::bind::shared(ctx)?,
        super::bind::node_of(this)?,
        name,
    );
    #[cfg(not(feature = "js-custom-elements"))]
    Ok(Watch::default())
}

/// [`changed`] for a table row.
#[inline(always)]
#[allow(unused_variables)]
pub(crate) fn changed_this(ctx: &Ctx, w: Watch) -> Result<()> {
    #[cfg(feature = "js-custom-elements")]
    if w.0.is_some() {
        return changed(ctx, &super::bind::shared(ctx)?, w);
    }
    Ok(())
}

/// After the write noted by [`watch`].
#[inline(always)]
#[allow(unused_variables)]
pub(crate) fn changed(ctx: &Ctx, s: &std::rc::Rc<super::Shared>, w: Watch) -> Result<()> {
    #[cfg(feature = "js-custom-elements")]
    if let Some(note) = w.0 {
        return super::custom::changed(ctx, s, note, false);
    }
    Ok(())
}

/// [`changed`] for a write that may change nothing (an inline style property): no reaction
/// for the same value.
#[inline(always)]
#[allow(unused_variables)]
pub(crate) fn changed_if_different(
    ctx: &Ctx,
    s: &std::rc::Rc<super::Shared>,
    w: Watch,
) -> Result<()> {
    #[cfg(feature = "js-custom-elements")]
    if let Some(note) = w.0 {
        return super::custom::changed(ctx, s, note, true);
    }
    Ok(())
}
