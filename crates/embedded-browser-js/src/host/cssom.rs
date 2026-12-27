//! CSSOM style sheet access (docs/js/web-apis.md): `<style>.sheet`, `<link>.sheet`,
//! `document.styleSheets`, and the sheets', rules' and declarations' objects over them.
//!
//! Every object is one Rust class, [`Css`], holding what names its part of the core's sheet:
//! the owner element, and for a rule list, rule or declaration the id of the rule (0 for the
//! sheet's own list). Nothing of the sheet is kept here: each read asks the core
//! (`Dom::cssom_*`), so lists are live, and writes go through the core's budget.
//!
//! A rule's id names the rule, not its position: the core moves its path as rules are inserted
//! and deleted before it, and a rule that was deleted (or whose sheet was replaced) has no path
//! any more, so a held object reads as a rule with no sheet. One live object exists for a
//! rule, its declarations and its list at a time (`known`, a weak table cleared by the objects'
//! finalizers, as the node wrappers' is), so `sheet.cssRules[0] === sheet.cssRules[0]`. The
//! objects are counted on the JS meter while they live, with their table entry; the ids are the
//! core's, charged there, and at most as many as the sheet's rules.
//!
//! One `CSSStyleSheet` interface serves both kinds of sheet. An element's sheet is a [`Css`];
//! a constructed sheet (`shadow.rs`, with the shadow features) is its own object, and the
//! members that both have dispatch on which this is.

use std::rc::Rc;

use embedded_browser::{CssRule, DomError, NodeHandle};
use rquickjs::class::{JsClass, Trace, Tracer, Writable};
use rquickjs::{Class, Constructor, Ctx, Exception, JsLifetime, Object, Result, Value, qjs};

use super::Shared;
use super::bind::{self, If, Keep, On, cx, shared};
use super::events;
use super::node;
use super::table::{self, Argv, Member, Read, Write, string};

/// What each object here costs outside the JS heap: its class cell and its table entry.
const CSS_BYTES: usize =
    std::mem::size_of::<Css>() + 16 + 2 * std::mem::size_of::<(Key, qjs::JSValue)>();

/// What names an object that has one live twin: its kind (the tags below), its owner and the
/// rule's id.
pub(crate) type Key = (u8, NodeHandle, u64);
const LIST: u8 = 0;
const RULE: u8 = 1;
const STYLE: u8 = 2;
const MEDIA: u8 = 3;

#[derive(Clone)]
enum Kind {
    /// An element's sheet, by its owner.
    Sheet(NodeHandle),
    /// `document.styleSheets`.
    Sheets,
    /// The rules of the sheet (id 0) or of the rule with the id.
    Rules(NodeHandle, u64),
    Rule(NodeHandle, u64),
    /// The declarations of the rule with the id.
    Style(NodeHandle, u64),
    /// `sheet.media`: the owner's `media` attribute, read when asked.
    Media(Option<NodeHandle>),
}

impl Kind {
    fn key(&self) -> Option<Key> {
        match *self {
            Kind::Rules(o, id) => Some((LIST, o, id)),
            Kind::Rule(o, id) => Some((RULE, o, id)),
            Kind::Style(o, id) => Some((STYLE, o, id)),
            Kind::Media(Some(o)) => Some((MEDIA, o, 0)),
            _ => None,
        }
    }
}

pub(crate) struct Css {
    kind: Kind,
    host: Option<Rc<Shared>>,
}

impl Drop for Css {
    fn drop(&mut self) {
        if let Some(h) = self.host.take() {
            h.meter.sub(CSS_BYTES);
            if let Some(k) = self.kind.key() {
                h.css_forget(k);
            }
        }
    }
}

// SAFETY: no lifetime but 'js, which does not occur.
unsafe impl<'js> JsLifetime<'js> for Css {
    type Changed<'to> = Css;
}

impl<'js> Trace<'js> for Css {
    fn trace<'a>(&self, _: Tracer<'a, 'js>) {}
}

impl<'js> JsClass<'js> for Css {
    const NAME: &'static str = "CSSOM";
    type Mutable = Writable;
    fn constructor(_ctx: &Ctx<'js>) -> Result<Option<Constructor<'js>>> {
        Ok(None)
    }
}

pub(crate) const MEMBERS: &[Member] = &[
    // ---- the elements and the document ----
    Member::get(On::StyleEl, c"sheet", Read::Js(element_sheet)),
    Member::get(On::LinkEl, c"sheet", Read::Js(element_sheet)),
    // Reflected attributes (React's container clear reads `rel`).
    Member::prop(
        On::LinkEl,
        c"href",
        Read::Js(super::document::href),
        Write::Attr("href"),
    ),
    Member::reflect(On::LinkEl, c"rel", "rel"),
    Member::reflect(On::LinkEl, c"media", "media"),
    Member::reflect(On::LinkEl, c"type", "type"),
    Member::reflect(On::LinkEl, c"as", "as"),
    Member::get(On::CssDoc, c"styleSheets", Read::Js(style_sheets)),
    // ---- CSSStyleSheet ----
    Member::get(On::SheetM, c"ownerNode", Read::Js(owner_node)),
    Member::get(On::SheetM, c"href", Read::Js(sheet_href)),
    Member::get(On::SheetM, c"type", Read::Js(text_css)),
    Member::get(On::SheetM, c"title", Read::Js(sheet_title)),
    Member::get(On::SheetM, c"media", Read::Js(sheet_media)),
    Member::prop(
        On::SheetM,
        c"disabled",
        Read::Js(sheet_disabled),
        Write::Js(set_sheet_disabled),
    ),
    Member::get(On::SheetM, c"parentStyleSheet", Read::Js(null)),
    Member::get(On::SheetM, c"ownerRule", Read::Js(null)),
    Member::get(On::SheetM, c"cssRules", Read::Js(sheet_rules)),
    Member::get(On::SheetM, c"rules", Read::Js(sheet_rules)),
    Member::call(On::SheetM, c"insertRule", 1, sheet_insert_rule),
    Member::call(On::SheetM, c"deleteRule", 1, sheet_delete_rule),
    // ---- StyleSheetList, CSSRuleList, MediaList ----
    Member::get(On::SheetListM, c"length", Read::Js(list_length)),
    Member::call(On::SheetListM, c"item", 1, list_item),
    Member::get(On::RuleListM, c"length", Read::Js(list_length)),
    Member::call(On::RuleListM, c"item", 1, list_item),
    Member::get(On::MediaM, c"mediaText", Read::Js(media_text)),
    Member::get(On::MediaM, c"length", Read::Js(media_length)),
    Member::call(On::MediaM, c"item", 1, media_item),
    Member::call(On::MediaM, c"toString", 0, media_to_string),
    // ---- CSSRule and its kinds ----
    Member::get(On::RuleM, c"type", Read::Js(rule_type)),
    Member::get(On::RuleM, c"cssText", Read::Js(rule_css_text)),
    Member::get(On::RuleM, c"parentStyleSheet", Read::Js(rule_sheet)),
    Member::get(On::RuleM, c"parentRule", Read::Js(rule_parent)),
    Member::konst(On::RuleM, c"STYLE_RULE", 1),
    Member::konst(On::RuleM, c"CHARSET_RULE", 2),
    Member::konst(On::RuleM, c"IMPORT_RULE", 3),
    Member::konst(On::RuleM, c"MEDIA_RULE", 4),
    Member::konst(On::RuleM, c"FONT_FACE_RULE", 5),
    Member::konst(On::RuleM, c"PAGE_RULE", 6),
    Member::konst(On::RuleM, c"KEYFRAMES_RULE", 7),
    Member::konst(On::RuleM, c"KEYFRAME_RULE", 8),
    Member::konst(On::RuleM, c"NAMESPACE_RULE", 10),
    Member::konst(On::RuleM, c"SUPPORTS_RULE", 12),
    Member::get(On::GroupM, c"cssRules", Read::Js(rule_rules)),
    Member::call(On::GroupM, c"insertRule", 1, rule_insert_rule),
    Member::call(On::GroupM, c"deleteRule", 1, rule_delete_rule),
    Member::get(On::StyleRuleM, c"selectorText", Read::Js(selector_text)),
    Member::prop(
        On::StyleRuleM,
        c"style",
        Read::Js(rule_style),
        Write::Js(set_rule_style),
    ),
    Member::get(On::CondM, c"conditionText", Read::Js(condition_text)),
    Member::get(On::ImportM, c"href", Read::Js(import_href)),
    Member::prop(
        On::FontFaceM,
        c"style",
        Read::Js(rule_style),
        Write::Js(set_rule_style),
    ),
    Member::get(On::KeyframesM, c"name", Read::Js(rule_name)),
    Member::get(On::KeyframesM, c"cssRules", Read::Js(rule_rules)),
    Member::call(On::KeyframesM, c"appendRule", 1, rule_append_rule),
    Member::call(On::KeyframesM, c"deleteRule", 1, rule_delete_rule),
    Member::get(On::KeyframeM, c"keyText", Read::Js(key_text)),
    Member::prop(
        On::KeyframeM,
        c"style",
        Read::Js(rule_style),
        Write::Js(set_rule_style),
    ),
    // ---- CSSStyleDeclaration of a rule ----
    Member::prop(
        On::DeclM,
        c"cssText",
        Read::Js(decl_css_text),
        Write::Js(set_decl_css_text),
    ),
    Member::get(On::DeclM, c"length", Read::Js(decl_length)),
    Member::call(On::DeclM, c"item", 1, decl_item),
    Member::call(On::DeclM, c"getPropertyValue", 1, decl_get_value),
    Member::call(On::DeclM, c"getPropertyPriority", 1, decl_get_priority),
    Member::call(On::DeclM, c"setProperty", 2, decl_set_property),
    Member::call(On::DeclM, c"removeProperty", 1, decl_remove_property),
    Member::get(On::DeclM, c"parentRule", Read::Js(decl_parent)),
    // ---- what the lists and declarations answer for names they do not have ----
    Member::call(On::CssTraps, c"set", 4, assign_trap),
    Member::call(On::CssTraps, c"get", 3, access_trap),
];

fn text_css<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    string(ctx, "text/css")
}

fn null<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    Ok(Value::new_null(ctx.clone()))
}

fn illegal(ctx: &Ctx) -> rquickjs::Error {
    Exception::throw_type(ctx, "Illegal invocation")
}

/// `this` as one of this module's objects.
fn kind_of(ctx: &Ctx, this: &Value) -> Result<Kind> {
    let c = Class::<Css>::from_value(this).map_err(|_| illegal(ctx))?;
    let k = c.borrow().kind.clone();
    Ok(k)
}

/// `this` as one of this module's objects, without raising anything when it is not.
fn css_kind(this: &Value) -> Option<Kind> {
    let c = Class::<Css>::from_value(this).ok()?;
    let k = c.borrow().kind.clone();
    Some(k)
}

fn make<'js>(ctx: &Ctx<'js>, s: &Rc<Shared>, kind: Kind, i: If) -> Result<Value<'js>> {
    let proto = node::proto(ctx, s, i)?;
    let key = kind.key();
    s.meter.add(CSS_BYTES);
    let css = Css {
        kind,
        host: Some(s.clone()),
    };
    let v = Class::instance_proto(css, proto)?.into_value();
    if let Some(k) = key {
        // A collection while the object was made may have deferred an entry of this key.
        s.css_reap();
        s.dom.borrow().css.borrow_mut().insert(k, v.as_raw());
    }
    Ok(v)
}

impl Shared {
    /// Removes the weak entry of a finalized object; when the table is busy (a finalizer that
    /// runs while `dom` is borrowed, as at teardown) the key waits in `css_dead`, which
    /// [`reap`](Self::css_reap) empties before any lookup or insert.
    fn css_forget(&self, key: Key) {
        let removed = self
            .dom
            .try_borrow()
            .ok()
            .and_then(|st| st.css.try_borrow_mut().ok().map(|mut t| t.remove(&key)));
        if removed.is_none()
            && let Ok(mut dead) = self.css_dead.try_borrow_mut()
        {
            dead.push(key);
        }
    }

    /// Removes the entries whose removal was deferred. Nothing can have re-inserted such a key
    /// since: every insert reaps first.
    fn css_reap(&self) {
        let dead = std::mem::take(&mut *self.css_dead.borrow_mut());
        if !dead.is_empty() {
            let st = self.dom.borrow();
            let mut t = st.css.borrow_mut();
            for k in dead {
                t.remove(&k);
            }
        }
    }
}

/// The live object of `key`, if it has one.
fn known<'js>(ctx: &Ctx<'js>, s: &Shared, key: Key) -> Option<Value<'js>> {
    s.css_reap();
    let raw = s.dom.borrow().css.borrow().get(&key).copied()?;
    // SAFETY: an entry is removed by its object's finalizer, so `raw` is a live object; the dup
    // makes the reference ours.
    Some(unsafe { Value::from_raw(ctx.clone(), qjs::JS_DupValue(ctx.as_raw().as_ptr(), raw)) })
}

/// The object of `kind` that is live, or a new one.
fn twin<'js>(ctx: &Ctx<'js>, s: &Rc<Shared>, kind: Kind, i: If) -> Result<Value<'js>> {
    if let Some(v) = kind.key().and_then(|k| known(ctx, s, k)) {
        return Ok(v);
    }
    make(ctx, s, kind, i)
}

/// A WebIDL `unsigned long` index from an argument (missing is 0; negative or past 2^32 wraps,
/// so it is out of range for any list).
fn index(v: Option<f64>) -> usize {
    match v {
        Some(n) if n.is_finite() => (n.trunc().rem_euclid(4_294_967_296.0)) as usize,
        _ => 0,
    }
}

// ---- the elements and the document ----

/// `style.sheet`, `link.sheet`: null without a sheet; the same object while there is one.
fn element_sheet<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let Some(owner) = bind::node_of(this)? else {
        return null(ctx, this);
    };
    if !cx(ctx, &s, |cx| cx.dom.cssom_has_sheet(owner))? {
        return null(ctx, this);
    }
    sheet_of(ctx, &s, owner)
}

/// The sheet object of `owner`, kept in its wrapper's data.
fn sheet_of<'js>(ctx: &Ctx<'js>, s: &Rc<Shared>, owner: NodeHandle) -> Result<Value<'js>> {
    let w = node::wrap(ctx, s, owner)?.ok_or_else(|| Exception::throw_internal(ctx, "no owner"))?;
    let data = events::data(ctx, &w)?;
    let v = table::prop(&data, "sheet")?;
    if v.is_object() {
        return Ok(v);
    }
    let sheet = make(ctx, s, Kind::Sheet(owner), If::CSSStyleSheet)?;
    table::put(&data, "sheet", sheet.clone())?;
    Ok(sheet)
}

/// `document.styleSheets`, one object per document.
fn style_sheets<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let w = node::Wrapper::from_value(this).map_err(|_| illegal(ctx))?;
    let data = events::data(ctx, &w)?;
    let v = table::prop(&data, "sheets")?;
    if v.is_object() {
        return Ok(v);
    }
    let list = make(ctx, &s, Kind::Sheets, If::StyleSheetList)?;
    table::put(&data, "sheets", list.clone())?;
    Ok(list)
}

// ---- CSSStyleSheet ----

/// The owner of an element's sheet; `None` for a constructed one.
fn sheet_owner(this: &Value) -> Option<NodeHandle> {
    let c = Class::<Css>::from_value(this).ok()?;
    match c.borrow().kind {
        Kind::Sheet(o) => Some(o),
        _ => None,
    }
}

fn owner_node<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    match sheet_owner(this) {
        Some(o) => bind::wrap(ctx, &shared(ctx)?, Some(o)),
        None => null(ctx, this),
    }
}

/// A link's `href` against the page's URL; null for a `<style>`.
fn sheet_href<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let Some(o) = sheet_owner(this) else {
        return null(ctx, this);
    };
    let href = bind::dom(ctx, |cx| {
        let d = &*cx.dom;
        (d.tag(o).as_deref() == Some("link"))
            .then(|| d.attr(o, "href"))
            .flatten()
    })?;
    let page = super::web::current(ctx)?;
    match href.and_then(|h| page.join(&h).ok()) {
        Some(u) => string(ctx, u.as_str()),
        None => null(ctx, this),
    }
}

fn owner_attr(ctx: &Ctx, this: &Value, name: &str) -> Result<Option<String>> {
    let Some(o) = sheet_owner(this) else {
        return Ok(None);
    };
    bind::dom(ctx, |cx| cx.dom.attr(o, name))
}

fn sheet_title<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    match owner_attr(ctx, this, "title")?.filter(|t| !t.is_empty()) {
        Some(t) => string(ctx, &t),
        None => null(ctx, this),
    }
}

fn sheet_media<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    twin(
        ctx,
        &shared(ctx)?,
        Kind::Media(sheet_owner(this)),
        If::MediaList,
    )
}

fn sheet_disabled<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let off = match sheet_owner(this) {
        Some(o) => bind::dom(ctx, |cx| cx.dom.cssom_disabled(o))?,
        None => false,
    };
    Ok(Value::new_bool(ctx.clone(), off))
}

fn set_sheet_disabled<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    if let Some(o) = sheet_owner(this) {
        let off = table::truthy(&v);
        bind::dom(ctx, |cx| cx.dom.cssom_set_disabled(o, off))?;
    }
    Ok(())
}

fn sheet_rules<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    match sheet_owner(this) {
        Some(o) => twin(ctx, &shared(ctx)?, Kind::Rules(o, 0), If::CSSRuleList),
        None => constructed::rules(ctx, this),
    }
}

fn sheet_insert_rule<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    match sheet_owner(this) {
        Some(o) => insert_at(ctx, o, 0, args, false),
        None => constructed::insert_rule(ctx, this, args),
    }
}

fn sheet_delete_rule<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    match sheet_owner(this) {
        Some(o) => delete_at(ctx, o, 0, args),
        None => constructed::delete_rule(ctx, this, args),
    }
}

/// What a constructed sheet (the shadow features) answers for the members it shares with an
/// element's.
#[cfg(feature = "js-shadow-shim")]
mod constructed {
    pub(super) use crate::host::shadow::{css_rules as rules, delete_rule, insert_rule};
}

#[cfg(not(feature = "js-shadow-shim"))]
mod constructed {
    use super::*;

    pub(super) fn rules<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
        Err(illegal(ctx))
    }
    pub(super) fn insert_rule<'js>(
        ctx: &Ctx<'js>,
        _this: &Value<'js>,
        _args: &Argv<'_, 'js>,
    ) -> Result<Value<'js>> {
        Err(illegal(ctx))
    }
    pub(super) fn delete_rule<'js>(
        ctx: &Ctx<'js>,
        _this: &Value<'js>,
        _args: &Argv<'_, 'js>,
    ) -> Result<Value<'js>> {
        Err(illegal(ctx))
    }
}

/// The path of the rule list of rule `id` (0: the sheet's own); a rule that is no more in its
/// sheet has none, which is an `InvalidStateError` for what writes to its list.
fn list_path(ctx: &Ctx, owner: NodeHandle, id: u64) -> Result<Vec<usize>> {
    if id == 0 {
        return Ok(Vec::new());
    }
    bind::dom(ctx, |cx| cx.dom.cssom_rule_path(owner, id))?.ok_or_else(|| {
        Exception::throw_dom(ctx, "InvalidStateError", "the rule is not in a style sheet")
    })
}

/// `insertRule(rule, index = 0)` into the list of rule `list` (`appendRule` puts it last),
/// after a retry past a collection when the budget refused it.
fn insert_at<'js>(
    ctx: &Ctx<'js>,
    owner: NodeHandle,
    list: u64,
    args: &Argv<'_, 'js>,
    append: bool,
) -> Result<Value<'js>> {
    let rule = args.string(0)?;
    let at = match append {
        true => usize::MAX,
        false => index(args.number(1)?),
    };
    let path = list_path(ctx, owner, list)?;
    let s = shared(ctx)?;
    let r = table::retrying(ctx, || {
        cx(ctx, &s, |cx| {
            let at = match at {
                usize::MAX => cx.dom.cssom_rule_count(owner, &path).unwrap_or(0),
                at => at,
            };
            cx.dom.cssom_insert_rule(owner, &path, &rule, at)
        })
        .map(Some)
    })?;
    #[cfg(test)]
    super::check_budget(&s.meter);
    let at = r
        .unwrap_or(Err(DomError::NotFound))
        .map_err(|e| bind::dom_error(ctx, e))?;
    Ok(Value::new_number(ctx.clone(), at as f64))
}

fn delete_at<'js>(
    ctx: &Ctx<'js>,
    owner: NodeHandle,
    list: u64,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let at = index(args.number(0)?);
    let path = list_path(ctx, owner, list)?;
    bind::dom(ctx, |cx| cx.dom.cssom_delete_rule(owner, &path, at))?
        .map_err(|e| bind::dom_error(ctx, e))?;
    Ok(Value::new_undefined(ctx.clone()))
}

// ---- StyleSheetList, CSSRuleList, MediaList ----

fn list_length<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let n = match kind_of(ctx, this)? {
        Kind::Sheets => bind::dom(ctx, |cx| cx.dom.cssom_sheets().len())?,
        Kind::Rules(o, id) => match rules_path(ctx, o, id)? {
            Some(p) => bind::dom(ctx, |cx| cx.dom.cssom_rule_count(o, &p))?.unwrap_or(0),
            None => 0,
        },
        _ => return Err(illegal(ctx)),
    };
    Ok(Value::new_number(ctx.clone(), n as f64))
}

/// The path of the list `Kind::Rules(owner, id)` is of; `None` for a rule that is gone.
fn rules_path(ctx: &Ctx, owner: NodeHandle, id: u64) -> Result<Option<Vec<usize>>> {
    match id {
        0 => Ok(Some(Vec::new())),
        id => bind::dom(ctx, |cx| cx.dom.cssom_rule_path(owner, id)),
    }
}

/// The `i`th sheet or rule, or null.
fn nth<'js>(ctx: &Ctx<'js>, kind: &Kind, i: usize) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    match kind {
        Kind::Sheets => {
            let owner = bind::dom(ctx, |cx| cx.dom.cssom_sheets().get(i).copied())?;
            match owner {
                Some(o) => sheet_of(ctx, &s, o),
                None => Ok(Value::new_null(ctx.clone())),
            }
        }
        Kind::Rules(o, id) => match rules_path(ctx, *o, *id)? {
            Some(mut path) => {
                path.push(i);
                rule_object(ctx, &s, *o, path)
            }
            None => Ok(Value::new_null(ctx.clone())),
        },
        _ => Err(illegal(ctx)),
    }
}

fn list_item<'js>(ctx: &Ctx<'js>, this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let kind = kind_of(ctx, this)?;
    match args.number(0)? {
        Some(n) if n >= 0.0 && n.is_finite() => nth(ctx, &kind, n as usize),
        _ => null(ctx, this),
    }
}

fn media_queries(ctx: &Ctx, this: &Value) -> Result<Vec<String>> {
    let Kind::Media(o) = kind_of(ctx, this)? else {
        return Err(illegal(ctx));
    };
    let text = match o {
        Some(o) => bind::dom(ctx, |cx| cx.dom.attr(o, "media"))?.unwrap_or_default(),
        None => String::new(),
    };
    Ok(text
        .split(',')
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_owned)
        .collect())
}

fn media_text<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    string(ctx, &media_queries(ctx, this)?.join(", "))
}

fn media_to_string<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    media_text(ctx, this)
}

fn media_length<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    Ok(Value::new_number(
        ctx.clone(),
        media_queries(ctx, this)?.len() as f64,
    ))
}

fn media_item<'js>(ctx: &Ctx<'js>, this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let q = media_queries(ctx, this)?;
    match args.number(0)? {
        Some(n) if n >= 0.0 && (n as usize) < q.len() => string(ctx, &q[n as usize]),
        _ => null(ctx, this),
    }
}

// ---- rules ----

/// The interface a rule's object has: its own where this host names it, else the base (or the
/// grouping rule when it holds rules).
fn rule_iface(r: &CssRule) -> If {
    match r.interface {
        "CSSStyleRule" => If::CSSStyleRule,
        "CSSMediaRule" => If::CSSMediaRule,
        "CSSSupportsRule" => If::CSSSupportsRule,
        "CSSImportRule" => If::CSSImportRule,
        "CSSFontFaceRule" => If::CSSFontFaceRule,
        "CSSKeyframesRule" => If::CSSKeyframesRule,
        "CSSKeyframeRule" => If::CSSKeyframeRule,
        _ if r.has_rules => If::CSSGroupingRule,
        _ => If::CSSRule,
    }
}

/// The object of the rule at `path`, or null when there is none: the live one if the rule has
/// one, else a new one (the core gives the rule its id, which stays with it).
fn rule_object<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    owner: NodeHandle,
    path: Vec<usize>,
) -> Result<Value<'js>> {
    let Some(id) = bind::dom(ctx, |cx| cx.dom.cssom_rule_id(owner, &path))?
        .map_err(|e| bind::dom_error(ctx, e))?
    else {
        return Ok(Value::new_null(ctx.clone()));
    };
    if let Some(v) = known(ctx, s, (RULE, owner, id)) {
        return Ok(v);
    }
    match bind::dom(ctx, |cx| cx.dom.cssom_rule(owner, &path))? {
        Some(r) => make(ctx, s, Kind::Rule(owner, id), rule_iface(&r)),
        None => Ok(Value::new_null(ctx.clone())),
    }
}

/// What `this` rule is now: its owner and id, and where it is and what the core says of it if
/// it is still in its sheet.
struct Rule {
    owner: NodeHandle,
    id: u64,
    at: Option<(Vec<usize>, CssRule)>,
}

impl Rule {
    /// What a rule that has gone reads as: empty.
    fn rule(&self) -> CssRule {
        self.at.as_ref().map(|a| a.1.clone()).unwrap_or_default()
    }
}

fn rule_of(ctx: &Ctx, this: &Value) -> Result<Rule> {
    let Kind::Rule(owner, id) = kind_of(ctx, this)? else {
        return Err(illegal(ctx));
    };
    let at = bind::dom(ctx, |cx| {
        let path = cx.dom.cssom_rule_path(owner, id)?;
        let rule = cx.dom.cssom_rule(owner, &path)?;
        Some((path, rule))
    })?;
    Ok(Rule { owner, id, at })
}

/// The path of the rule `this` is, or the `InvalidStateError` of a rule that has gone.
fn live_path(ctx: &Ctx, rule: &Rule) -> Result<Vec<usize>> {
    match &rule.at {
        Some((p, _)) => Ok(p.clone()),
        None => Err(Exception::throw_dom(
            ctx,
            "InvalidStateError",
            "the rule is not in a style sheet",
        )),
    }
}

fn rule_type<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let r = rule_of(ctx, this)?.rule();
    Ok(Value::new_int(ctx.clone(), i32::from(r.rule_type)))
}

fn rule_css_text<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    string(ctx, &rule_of(ctx, this)?.rule().css_text)
}

fn rule_sheet<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let r = rule_of(ctx, this)?;
    match r.at {
        Some(_) => sheet_of(ctx, &shared(ctx)?, r.owner),
        None => null(ctx, this),
    }
}

fn rule_parent<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let r = rule_of(ctx, this)?;
    let Some((mut path, _)) = r.at else {
        return null(ctx, this);
    };
    path.pop();
    match path.is_empty() {
        true => null(ctx, this),
        false => rule_object(ctx, &shared(ctx)?, r.owner, path),
    }
}

/// `cssRules` of a grouping rule or `@keyframes`: the list of the rule.
fn rule_rules<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let r = rule_of(ctx, this)?;
    twin(
        ctx,
        &shared(ctx)?,
        Kind::Rules(r.owner, r.id),
        If::CSSRuleList,
    )
}

fn rule_insert_rule<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let r = rule_of(ctx, this)?;
    live_path(ctx, &r)?;
    insert_at(ctx, r.owner, r.id, args, false)
}

fn rule_append_rule<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let r = rule_of(ctx, this)?;
    live_path(ctx, &r)?;
    insert_at(ctx, r.owner, r.id, args, true)?;
    Ok(Value::new_undefined(ctx.clone()))
}

fn rule_delete_rule<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let r = rule_of(ctx, this)?;
    live_path(ctx, &r)?;
    delete_at(ctx, r.owner, r.id, args)
}

fn attribute<'js>(ctx: &Ctx<'js>, this: &Value<'js>, name: &str) -> Result<Value<'js>> {
    let r = rule_of(ctx, this)?.rule();
    let v = r.attributes.iter().find(|(n, _)| *n == name);
    string(ctx, v.map_or("", |(_, v)| v.as_str()))
}

fn selector_text<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    attribute(ctx, this, "selectorText")
}

fn condition_text<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    attribute(ctx, this, "conditionText")
}

fn import_href<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    attribute(ctx, this, "href")
}

fn rule_name<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    attribute(ctx, this, "name")
}

fn key_text<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    attribute(ctx, this, "keyText")
}

/// `rule.style`: the declarations of the rule, one object while it is live.
fn rule_style<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let r = rule_of(ctx, this)?;
    twin(
        ctx,
        &shared(ctx)?,
        Kind::Style(r.owner, r.id),
        If::CSSStyleDeclaration,
    )
}

/// `rule.style = text` is `rule.style.cssText = text` (`[PutForwards=cssText]`).
fn set_rule_style<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    let style = rule_style(ctx, this)?;
    write_css_text(ctx, &style, v)
}

// ---- a rule's declarations ----

/// `this` declarations: the rule's owner and id.
fn style_of(ctx: &Ctx, this: &Value) -> Result<(NodeHandle, u64)> {
    match kind_of(ctx, this)? {
        Kind::Style(o, id) => Ok((o, id)),
        _ => Err(illegal(ctx)),
    }
}

/// The path of the rule of `this` declarations, or `None` when the rule has gone: its
/// declarations read as empty and writes to them change nothing visible (as a removed rule's
/// block, which is no one's).
fn style_path(ctx: &Ctx, this: &Value) -> Result<Option<(NodeHandle, Vec<usize>)>> {
    let (o, id) = style_of(ctx, this)?;
    Ok(bind::dom(ctx, |cx| cx.dom.cssom_rule_path(o, id))?.map(|p| (o, p)))
}

fn decl_css_text<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let t = match style_path(ctx, this)? {
        Some((o, p)) => bind::dom(ctx, |cx| cx.dom.cssom_style_text(o, &p))?.unwrap_or_default(),
        None => String::new(),
    };
    string(ctx, &t)
}

/// `style.cssText = text` replaces the declarations.
fn set_decl_css_text<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    write_css_text(ctx, this, v)
}

fn write_css_text<'js>(ctx: &Ctx<'js>, style: &Value<'js>, v: Value<'js>) -> Result<()> {
    let css = table::nullish_string(v)?;
    let Some((o, p)) = style_path(ctx, style)? else {
        return Ok(());
    };
    let s = shared(ctx)?;
    let r = table::retrying(ctx, || {
        cx(ctx, &s, |cx| cx.dom.cssom_style_set_text(o, &p, &css)).map(Some)
    })?;
    r.unwrap_or(Ok(())).map_err(|e| bind::dom_error(ctx, e))
}

fn names(ctx: &Ctx, this: &Value) -> Result<Vec<String>> {
    Ok(match style_path(ctx, this)? {
        Some((o, p)) => bind::dom(ctx, |cx| cx.dom.cssom_style_names(o, &p))?.unwrap_or_default(),
        None => Vec::new(),
    })
}

fn decl_length<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    Ok(Value::new_number(
        ctx.clone(),
        names(ctx, this)?.len() as f64,
    ))
}

fn decl_item<'js>(ctx: &Ctx<'js>, this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let names = names(ctx, this)?;
    let n = match args.number(0)? {
        Some(n) if n >= 0.0 && n.is_finite() => names.get(n as usize),
        _ => None,
    };
    string(ctx, n.map_or("", String::as_str))
}

fn declared(ctx: &Ctx, this: &Value, property: &str) -> Result<(String, bool)> {
    Ok(match style_path(ctx, this)? {
        Some((o, p)) => {
            bind::dom(ctx, |cx| cx.dom.cssom_style_get(o, &p, property))?.unwrap_or_default()
        }
        None => Default::default(),
    })
}

fn decl_get_value<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    string(ctx, &declared(ctx, this, &args.string(0)?)?.0)
}

fn decl_get_priority<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let important = declared(ctx, this, &args.string(0)?)?.1;
    string(ctx, if important { "important" } else { "" })
}

/// Declare `property: value` in the rule of `style` (an empty value removes it); a rule that
/// has gone takes nothing.
fn set_declaration(
    ctx: &Ctx,
    style: &Value,
    property: &str,
    value: &str,
    important: bool,
) -> Result<()> {
    let Some((o, p)) = style_path(ctx, style)? else {
        return Ok(());
    };
    let s = shared(ctx)?;
    let r = table::retrying(ctx, || {
        cx(ctx, &s, |cx| {
            cx.dom.cssom_style_set(o, &p, property, value, important)
        })
        .map(Some)
    })?;
    r.unwrap_or(Ok(())).map_err(|e| bind::dom_error(ctx, e))
}

fn decl_set_property<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let property = args.string(0)?;
    let value = table::nullish_string(args.get(1))?;
    let priority = table::nullish_string(args.get(2))?;
    // CSSOM: a priority other than "" and "important" changes nothing.
    let important = match priority.to_ascii_lowercase().as_str() {
        "" => false,
        "important" => true,
        _ => return Ok(Value::new_undefined(ctx.clone())),
    };
    set_declaration(ctx, this, &property, &value, important)?;
    Ok(Value::new_undefined(ctx.clone()))
}

fn decl_remove_property<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let property = args.string(0)?;
    let Some((o, p)) = style_path(ctx, this)? else {
        return string(ctx, "");
    };
    let old = bind::dom(ctx, |cx| cx.dom.cssom_style_remove(o, &p, &property))?
        .map_err(|e| bind::dom_error(ctx, e))?;
    string(ctx, &old)
}

fn decl_parent<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let (o, id) = style_of(ctx, this)?;
    if let Some(v) = known(ctx, &s, (RULE, o, id)) {
        return Ok(v);
    }
    match style_path(ctx, this)? {
        Some((o, p)) => rule_object(ctx, &s, o, p),
        None => null(ctx, this),
    }
}

// ---- the lists' indexes and the declarations' camel-case names ----

/// The `get` trap of the proxy above the list and declaration prototypes, which sees the names
/// nothing before it has: `list[3]`, `style.backgroundColor`, and `Object.prototype`'s
/// members (through `Reflect.get`).
fn access_trap<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let (target, key, receiver) = (args.get(0), args.get(1), args.get(2));
    if let (Some(name), Some(kind)) = (
        key.as_string().and_then(|k| k.to_string().ok()),
        css_kind(&receiver),
    ) {
        match kind {
            Kind::Sheets | Kind::Rules(..) => {
                if let Ok(i) = name.parse::<u32>()
                    && i.to_string() == name
                {
                    let v = nth(ctx, &kind, i as usize)?;
                    return match v.is_null() {
                        true => Ok(Value::new_undefined(ctx.clone())),
                        false => Ok(v),
                    };
                }
            }
            Kind::Style(..) => {
                let css = super::views::css_name(&name);
                let (v, _) = declared(ctx, &receiver, &css)?;
                if !v.is_empty() {
                    return string(ctx, &v);
                }
                // A property the engine has, that the rule does not set, is empty.
                if bind::dom(ctx, |cx| cx.dom.cssom_property_known(&css))? {
                    return string(ctx, "");
                }
            }
            _ => {}
        }
    }
    let s = shared(ctx)?;
    let get = bind::kept(ctx, &s, Keep::ReflectGet)?
        .ok_or_else(|| Exception::throw_internal(ctx, "no Reflect.get"))?;
    table::call_fn(
        ctx,
        &get,
        &Value::new_undefined(ctx.clone()),
        &[target, key, receiver],
    )
}

/// The `set` trap of the same proxy: `style.backgroundColor = value` declares the property
/// (as `setProperty(name, value)`), for a name the engine has; any other name, and any name on
/// a list, is an own property of the object, as for any object.
fn assign_trap<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let (target, key, value, receiver) = (args.get(0), args.get(1), args.get(2), args.get(3));
    if let (Some(name), Some(Kind::Style(..))) = (
        key.as_string().and_then(|k| k.to_string().ok()),
        css_kind(&receiver),
    ) {
        let css = super::views::css_name(&name);
        if bind::dom(ctx, |cx| cx.dom.cssom_property_known(&css))? {
            let v = table::nullish_string(value)?;
            set_declaration(ctx, &receiver, &css, &v, false)?;
            return Ok(Value::new_bool(ctx.clone(), true));
        }
    }
    // Any other name is an own property of the object written, as for any object.
    let Some(o) = receiver.as_object() else {
        return Ok(Value::new_bool(ctx.clone(), false));
    };
    let atom = rquickjs::Atom::from_value(ctx.clone(), &key)?;
    let ok = o
        .prop(
            atom,
            rquickjs::object::Property::from(value)
                .writable()
                .configurable()
                .enumerable(),
        )
        .is_ok();
    let _ = target;
    Ok(Value::new_bool(ctx.clone(), ok))
}

/// The proxy that becomes the prototype of the list and declaration prototypes (`bind.rs`):
/// an empty object inheriting from `Object.prototype`, with [`access_trap`].
pub(crate) fn access<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    let target = Object::new(ctx.clone())?;
    let traps = Object::new(ctx.clone())?;
    table::install(ctx, &traps, On::CssTraps)?;
    // SAFETY: live values of this context; the result is owned by the returned Value.
    let v = unsafe {
        let raw =
            rquickjs::qjs::JS_NewProxy(ctx.as_raw().as_ptr(), target.as_raw(), traps.as_raw());
        Value::from_raw(ctx.clone(), raw)
    };
    v.into_object()
        .ok_or_else(|| Exception::throw_internal(ctx, "css proxy"))
}

/// Defines the document's `styleSheets` and makes the lists iterable (an array's iterator
/// reads `length` and the indexes).
pub(crate) fn install(ctx: &Ctx, s: &Rc<Shared>) -> Result<()> {
    table::install(ctx, &node::proto(ctx, s, If::Document)?, On::CssDoc)?;
    let iterator: Value = ctx.eval("Array.prototype[Symbol.iterator]")?;
    let symbol: Object = ctx.globals().get("Symbol")?;
    let key: Value = symbol.get("iterator")?;
    let atom = rquickjs::Atom::from_value(ctx.clone(), &key)?;
    for i in [If::CSSRuleList, If::StyleSheetList] {
        node::proto(ctx, s, i)?.prop(
            atom.clone(),
            rquickjs::object::Property::from(iterator.clone()),
        )?;
    }
    Ok(())
}
