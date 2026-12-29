//! Phase 3 (docs/js/j2-design.md, section 5): `location`, `history`, `localStorage` and
//! `sessionStorage`, `CSS.escape`, XPath, `navigator`, `requestAnimationFrame`, and the form
//! and select members the corpus reads.
//!
//! Rows of [`MEMBERS`], served by the trampolines in `table.rs`. `location` and the others are
//! plain objects made when the context is; the storage objects are [`Native`]s.
//!
//! **Storage** is one implementation with two backings (section 4: 64 KB per origin). Both are
//! a list of string pairs per origin. `sessionStorage`, and `localStorage` on a browser with no
//! store, live in [`Memory`], which the host keeps across pages (two areas of a tab survive a
//! navigation; all of it goes with the host). `localStorage` on a store is one blob per origin
//! under `ls.<origin>`, read and written whole on each call: the store may drop it at any time
//! (`BlobStore`), then the page sees an empty area.

use std::cell::RefCell;
use std::rc::Rc;

use embedded_browser::{Dom, DomError, HostCx, LogLevel, NodeHandle};
use rquickjs::prelude::Coerced;
use rquickjs::{Ctx, Exception, Object, Persistent, Result, Value};
use url::Url;

use super::bind::{self, If, Keep, On, cx, dom, shared, undefined, wrap_list};
use super::net::{Data, Proto, make, me, null};
use super::node;
use super::table::{self, Argv, Member, Read, Write, string, to_string};

/// Charged per item on top of key and value bytes: the list entry and two string headers.
/// Without it, thousands of empty items would cost far more memory than the quota says.
const ITEM_OVERHEAD: usize = 64;

/// What one origin may keep in `localStorage` or `sessionStorage` (section 4).
pub(crate) const AREA_BYTES: usize = 64 << 10;
/// What the host's memory areas may hold in all.
const MEMORY_BYTES: usize = 128 << 10;

/// The page's own state: what `history` changed.
#[derive(Default)]
pub(crate) struct Web {
    /// The URL after `pushState` or `replaceState` or a `#` change.
    url: Option<String>,
    /// Entries `pushState` added, plus the page.
    entries: u32,
    /// `history.state`.
    state: Option<Persistent<Value<'static>>>,
}

impl Web {
    /// Drops what roots JS values.
    pub(crate) fn clear(&mut self) {
        self.state = None;
    }
}

/// The areas that live in memory, by `s:origin` and `l:origin`.
#[derive(Default)]
pub(crate) struct Memory {
    areas: Vec<(String, Area)>,
}

/// One origin's items, in insertion order.
#[derive(Default)]
struct Area {
    items: Vec<(String, String)>,
}

impl Area {
    fn bytes(&self) -> usize {
        self.items
            .iter()
            .map(|(k, v)| ITEM_OVERHEAD + k.len() + v.len())
            .sum()
    }

    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for (k, v) in &self.items {
            for s in [k, v] {
                out.extend_from_slice(&(s.len() as u32).to_le_bytes());
                out.extend_from_slice(s.as_bytes());
            }
        }
        out
    }

    /// Whatever the bytes hold; a damaged blob is an empty area.
    fn decode(mut b: &[u8]) -> Self {
        let mut items = Vec::new();
        let take = |b: &mut &[u8]| -> Option<String> {
            let (n, rest) = b.split_first_chunk::<4>()?;
            let n = u32::from_le_bytes(*n) as usize;
            let s = rest.get(..n)?;
            let s = String::from_utf8(s.to_vec()).ok()?;
            *b = &rest[n..];
            Some(s)
        };
        while !b.is_empty() {
            let (Some(k), Some(v)) = (take(&mut b), take(&mut b)) else {
                return Self::default();
            };
            items.push((k, v));
        }
        Self { items }
    }
}

/// What a storage call does.
enum Op<'a> {
    Get(&'a str),
    Set(&'a str, &'a str),
    Remove(&'a str),
    Clear,
    Key(usize),
    Len,
}

enum Out {
    None,
    Str(String),
    Num(usize),
    /// The area would pass its cap.
    Quota,
}

/// The store entry (key and blob) of `origin`'s `localStorage` holding `items`: for test
/// harnesses that start a page with stored items (the simulator's `--seed-storage`).
pub fn local_storage_entry(origin: &str, items: &[(String, String)]) -> (String, Vec<u8>) {
    let area = Area {
        items: items.to_vec(),
    };
    (store_key(origin), area.encode())
}

/// The store key of an origin: `[0-9a-z._-]` only, each other byte as `_` and two hex digits.
fn store_key(origin: &str) -> String {
    let mut k = String::from("ls.");
    for b in origin.bytes() {
        match b {
            b'0'..=b'9' | b'a'..=b'z' | b'.' | b'-' => k.push(b as char),
            _ => k.push_str(&format!("_{b:02x}")),
        }
    }
    k
}

/// The origin that scopes storage: the page's, or `file:` for pages from files.
fn origin_of(page: &str) -> String {
    match Url::parse(page) {
        Ok(u) if u.origin().is_tuple() => u.origin().ascii_serialization(),
        Ok(u) => format!("{}:", u.scheme()),
        Err(_) => String::new(),
    }
}

/// Runs `op` on the area; returns whether it changed.
fn apply(area: &mut Area, op: Op, room: usize) -> (Out, bool) {
    match op {
        Op::Get(k) => {
            let v = area.items.iter().find(|(x, _)| x == k);
            (v.map_or(Out::None, |(_, v)| Out::Str(v.clone())), false)
        }
        Op::Set(k, v) => {
            let old = area
                .items
                .iter()
                .find(|(x, _)| x == k)
                .map_or(0, |(_, v)| ITEM_OVERHEAD + v.len() + k.len());
            if area.bytes() - old + ITEM_OVERHEAD + k.len() + v.len() > room {
                return (Out::Quota, false);
            }
            match area.items.iter_mut().find(|(x, _)| x == k) {
                Some(e) => e.1 = v.to_owned(),
                None => area.items.push((k.to_owned(), v.to_owned())),
            }
            (Out::None, true)
        }
        Op::Remove(k) => {
            let n = area.items.len();
            area.items.retain(|(x, _)| x != k);
            (Out::None, n != area.items.len())
        }
        Op::Clear => {
            let any = !area.items.is_empty();
            area.items.clear();
            (Out::None, any)
        }
        Op::Key(i) => (
            area.items
                .get(i)
                .map_or(Out::None, |(k, _)| Out::Str(k.clone())),
            false,
        ),
        Op::Len => (Out::Num(area.items.len()), false),
    }
}

fn storage_op(ctx: &Ctx, session: bool, op: Op) -> Result<Out> {
    let s = shared(ctx)?;
    let memory = s.memory.clone();
    cx(ctx, &s, |cx| run_storage(cx, &memory, session, op))
}

/// One storage call: the area is taken out of memory or the store, changed and put back.
fn run_storage(cx: &mut HostCx, memory: &Rc<RefCell<Memory>>, session: bool, op: Op) -> Out {
    let origin = origin_of(cx.net.page_url());
    let persistent = !session && cx.net.store().enabled();
    let (mut area, room) = if persistent {
        let area = cx
            .net
            .store()
            .get(&store_key(&origin))
            .map(|b| Area::decode(&b))
            .unwrap_or_default();
        (area, AREA_BYTES)
    } else {
        let key = format!("{}:{origin}", if session { 's' } else { 'l' });
        let mut m = memory.borrow_mut();
        let i = m.areas.iter().position(|(k, _)| *k == key);
        let area = i.map(|i| m.areas.remove(i).1).unwrap_or_default();
        let others: usize = m.areas.iter().map(|(_, a)| a.bytes()).sum();
        m.areas.push((key, Area::default()));
        (area, AREA_BYTES.min(MEMORY_BYTES.saturating_sub(others)))
    };
    let (out, changed) = apply(&mut area, op, room);
    if persistent {
        if changed {
            let key = store_key(&origin);
            if area.items.is_empty() {
                cx.net.store().remove(&key);
            } else {
                cx.net
                    .store()
                    .put(&key, &area.encode(), embedded_browser::Class::Data);
            }
        }
    } else {
        // The area goes back where `last` put its place (an empty one is not kept).
        let mut m = memory.borrow_mut();
        if area.items.is_empty() {
            m.areas.pop();
        } else if let Some(slot) = m.areas.last_mut() {
            slot.1 = area;
        }
    }
    out
}

// ---- Storage ----

fn which<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<bool> {
    me!(ctx, this, Storage(session));
    Ok(*session)
}

fn text_out<'js>(ctx: &Ctx<'js>, out: Out) -> Result<Value<'js>> {
    match out {
        Out::Str(s) => string(ctx, &s),
        Out::Num(n) => Ok(Value::new_int(ctx.clone(), n as i32)),
        Out::Quota => Err(Exception::throw_dom(
            ctx,
            "QuotaExceededError",
            "storage quota exceeded",
        )),
        Out::None => null(ctx),
    }
}

fn storage_get<'js>(ctx: &Ctx<'js>, this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let k = args.string(0)?;
    text_out(ctx, storage_op(ctx, which(ctx, this)?, Op::Get(&k))?)
}

fn storage_set<'js>(ctx: &Ctx<'js>, this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let (k, v) = (args.string(0)?, args.string(1)?);
    text_out(ctx, storage_op(ctx, which(ctx, this)?, Op::Set(&k, &v))?)?;
    undefined(ctx)
}

fn storage_remove<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let k = args.string(0)?;
    storage_op(ctx, which(ctx, this)?, Op::Remove(&k))?;
    undefined(ctx)
}

fn storage_clear<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    storage_op(ctx, which(ctx, this)?, Op::Clear)?;
    undefined(ctx)
}

fn storage_key<'js>(ctx: &Ctx<'js>, this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let i = args.number(0)?.unwrap_or(0.0).max(0.0) as usize;
    text_out(ctx, storage_op(ctx, which(ctx, this)?, Op::Key(i))?)
}

fn storage_length<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    text_out(ctx, storage_op(ctx, which(ctx, this)?, Op::Len)?)
}

// ---- location and history ----

/// The URL `location` reports: the page's, as `history` last set it.
pub(crate) fn current(ctx: &Ctx) -> Result<Url> {
    let s = shared(ctx)?;
    let set = s.web.borrow().url.clone();
    let base = match set {
        Some(u) => u,
        None => cx(ctx, &s, |cx| cx.net.page_url().to_owned())?,
    };
    Url::parse(&base).map_err(|_| Exception::throw_dom(ctx, "SecurityError", "no document URL"))
}

/// `document.URL`: `location.href`.
pub(crate) fn href<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    string(ctx, current(ctx)?.as_str())
}

/// `img.src`: the attribute resolved against the document's URL, `""` when absent.
pub(crate) fn img_src<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let raw = bind::on_node(ctx, this, |d, n| d.attr(n, "src"))?.flatten();
    string(ctx, &resolved(ctx, raw)?)
}

/// `img.currentSrc`: the candidate a responsive image chose, else `src` resolved.
pub(crate) fn img_current_src<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let (chosen, raw) =
        bind::on_node(ctx, this, |d, n| (d.chosen_image(n), d.attr(n, "src")))?.unwrap_or_default();
    match chosen {
        Some(url) => string(ctx, &url),
        None => string(ctx, &resolved(ctx, raw)?),
    }
}

/// `raw` (an attribute's URL) resolved against the document's URL; itself when it does not
/// parse, `""` when absent.
fn resolved(ctx: &Ctx, raw: Option<String>) -> Result<String> {
    let Some(raw) = raw.filter(|r| !r.is_empty()) else {
        return Ok(String::new());
    };
    let base = current(ctx)?;
    Ok(base.join(raw.trim()).map_or(raw, Into::into))
}

/// `location.href = target`, `assign`, `replace`: a change of the fragment alone stays in the
/// document, anything else is a navigation once the call returns.
pub(crate) fn go(ctx: &Ctx, target: &str) -> Result<()> {
    let cur = current(ctx)?;
    let to = cur
        .join(target)
        .map_err(|_| Exception::throw_dom(ctx, "SyntaxError", &format!("invalid URL: {target}")))?;
    let strip = |u: &Url| {
        let mut u = u.clone();
        u.set_fragment(None);
        u
    };
    if to.fragment().is_some() && strip(&to) == strip(&cur) {
        shared(ctx)?.web.borrow_mut().url = Some(to.into());
        return Ok(());
    }
    dom(ctx, |cx| cx.net.navigate(to.as_str()))
}

fn set_href<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, v: Value<'js>) -> Result<()> {
    go(ctx, &to_string(v)?)
}

/// The `location` accessor of the window and the document: the object, or a navigation.
pub(crate) fn location<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    bind::kept(ctx, &*shared(ctx)?, Keep::Location)?
        .ok_or_else(|| Exception::throw_internal(ctx, "no location"))
}

fn assign<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    go(ctx, &args.string(0)?)?;
    undefined(ctx)
}

fn reload<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, _args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    dom(ctx, |cx| {
        let url = cx.net.page_url().to_owned();
        cx.net.navigate(&url);
    })?;
    undefined(ctx)
}

fn to_href<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, _args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    string(ctx, current(ctx)?.as_str())
}

/// `pushState` and `replaceState`: `(state, title, url)`.
fn change_history<'js>(ctx: &Ctx<'js>, args: &Argv<'_, 'js>, push: bool) -> Result<()> {
    let s = shared(ctx)?;
    let target = args.get(2);
    if !target.is_undefined() && !target.is_null() {
        let cur = current(ctx)?;
        let to = cur.join(&to_string(target)?).map_err(|_| {
            Exception::throw_dom(ctx, "SecurityError", "invalid URL for the history")
        })?;
        // `same_origin` also accepts ws(s) for http(s); a history URL must keep the scheme. A
        // `file:` page is an opaque origin for requests, but a history entry reads nothing: it
        // may name another local path, as browsers allow.
        let local = cur.scheme() == "file" && to.scheme() == "file";
        if to.scheme() != cur.scheme()
            || !(local || embedded_browser::same_origin(cur.as_str(), to.as_str()))
        {
            return Err(Exception::throw_dom(
                ctx,
                "SecurityError",
                "history URL of another origin",
            ));
        }
        s.web.borrow_mut().url = Some(to.into());
    }
    let state = Persistent::save(ctx, args.get(0));
    let old = {
        let mut w = s.web.borrow_mut();
        if push {
            w.entries += 1;
        }
        w.state.replace(state)
    };
    drop(old);
    Ok(())
}

fn push_state<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    change_history(ctx, args, true)?;
    undefined(ctx)
}

fn replace_state<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    change_history(ctx, args, false)?;
    undefined(ctx)
}

fn history_state<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let st = s.web.borrow().state.clone();
    match st {
        Some(p) => p.restore(ctx),
        None => null(ctx),
    }
}

fn history_length<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    Ok(Value::new_int(
        ctx.clone(),
        shared(ctx)?.web.borrow().entries as i32 + 1,
    ))
}

/// `history.back()`, and `go(n)` for a negative `n`; forward has no entry to go to.
fn history_back<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    dom(ctx, |cx| cx.net.back())?;
    undefined(ctx)
}

fn history_go<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    if args.number(0)?.unwrap_or(0.0) < 0.0 {
        dom(ctx, |cx| cx.net.back())?;
    }
    undefined(ctx)
}

// ---- CSS.escape ----

// ---- crypto ----

/// Fills `out` from the OS's entropy on every call (`getrandom`; `esp_fill_random` on the
/// boards, which is only random with RF on or the bootloader's RNG enabled: docs/api.md).
/// `crypto.subtle` is not provided.
fn random_bytes(ctx: &Ctx, out: &mut [u8]) -> Result<()> {
    getrandom::fill(out)
        .map_err(|_| Exception::throw_dom(ctx, "OperationError", "no source of random numbers"))
}

/// The bytes of an integer typed array (any subclass), `None` for other values.
fn integer_array_bytes<'js>(obj: &Object<'js>) -> Option<std::ptr::NonNull<[u8]>> {
    use rquickjs::{TypedArray, U8Clamped};
    macro_rules! try_kinds {
        ($($t:ty),*) => {$(
            if let Ok(a) = TypedArray::<$t>::from_object(obj.clone()) {
                return a.as_raw();
            }
        )*};
    }
    try_kinds!(i8, u8, i16, u16, i32, u32, i64, u64, U8Clamped);
    None
}

/// `crypto.getRandomValues(view)`: an integer typed array of at most 64 KB, filled in place.
fn get_random_values<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let view = args.get(0);
    let mismatch = || Exception::throw_dom(ctx, "TypeMismatchError", "not an integer array");
    let obj = view.as_object().ok_or_else(mismatch)?;
    let mut raw = integer_array_bytes(obj).ok_or_else(mismatch)?;
    // SAFETY: the buffer is live and not detached (as_raw), and no JS runs while it is written.
    let bytes = unsafe { raw.as_mut() };
    if bytes.len() > 65_536 {
        return Err(Exception::throw_dom(
            ctx,
            "QuotaExceededError",
            "getRandomValues takes at most 65536 bytes",
        ));
    }
    random_bytes(ctx, bytes)?;
    Ok(view)
}

/// `crypto.randomUUID()`: a version 4 UUID.
fn random_uuid<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let mut b = [0u8; 16];
    random_bytes(ctx, &mut b)?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    let uuid = format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    );
    string(ctx, &uuid)
}

/// CSSOM's "serialize an identifier".
fn css_escape<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    string(ctx, &escape_ident(&args.string(0)?))
}

/// `CSS.escape`: `input` as a CSS identifier.
pub(crate) fn escape_ident(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let first = input.chars().next();
    for (i, c) in input.chars().enumerate() {
        let hex = c == '\u{7f}' || ('\u{1}'..='\u{1f}').contains(&c);
        let digit_start = c.is_ascii_digit() && (i == 0 || (i == 1 && first == Some('-')));
        match c {
            '\0' => out.push('\u{fffd}'),
            _ if hex || digit_start => out.push_str(&format!("\\{:x} ", c as u32)),
            '-' if i == 0 && input.len() == 1 => out.push_str("\\-"),
            c if c as u32 >= 0x80 || c == '-' || c == '_' || c.is_ascii_alphanumeric() => {
                out.push(c)
            }
            c => {
                out.push('\\');
                out.push(c);
            }
        }
    }
    out
}

// ---- XPath: nothing matches ----

/// `new XPathEvaluator()`.
pub(crate) fn new_xpath<'js>(
    ctx: &Ctx<'js>,
    _target: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let o = Object::new(ctx.clone())?;
    o.set_prototype(Some(&node::proto(ctx, &*shared(ctx)?, If::XPathEvaluator)?))?;
    Ok(o.into_value())
}

/// `createExpression`, `evaluate`: the object itself, which is also the empty result.
fn xpath_self<'js>(
    _ctx: &Ctx<'js>,
    this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    Ok(this.clone())
}

fn xpath_none<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    null(ctx)
}

/// `document.evaluate(...)`: an empty result.
pub(crate) fn document_evaluate<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    new_xpath(ctx, &Value::new_undefined(ctx.clone()), _args)
}

// ---- navigator ----

/// `Config::user_agent`, the string the core also sends as the `User-Agent` header.
fn ua_string(ctx: &Ctx) -> Result<String> {
    dom(ctx, |cx| cx.user_agent.to_owned())
}

/// The major version after `Chrome/` in the user agent, if it names Chrome.
fn chrome_major(ua: &str) -> Option<&str> {
    let v = ua.split("Chrome/").nth(1)?.split('.').next()?;
    (!v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())).then_some(v)
}

fn user_agent<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    string(ctx, &ua_string(ctx)?)
}

/// The user agent without `Mozilla/`, as browsers report it.
fn app_version<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    let ua = ua_string(ctx)?;
    string(ctx, ua.strip_prefix("Mozilla/").unwrap_or(&ua))
}

/// Chrome's vendor, when the user agent says Chrome; empty otherwise.
fn vendor<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    let ua = ua_string(ctx)?;
    string(
        ctx,
        if chrome_major(&ua).is_some() {
            "Google Inc."
        } else {
            ""
        },
    )
}

fn platform<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    string(ctx, "Linux")
}

/// `navigator.userAgentData` (the basics: `brands`, `mobile`, `platform`), only when the user
/// agent says Chrome, with the version it names.
fn user_agent_data<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    let ua = ua_string(ctx)?;
    let Some(major) = chrome_major(&ua) else {
        return undefined(ctx);
    };
    let brands = rquickjs::Array::new(ctx.clone())?;
    for (i, brand) in ["Chromium", "Google Chrome"].into_iter().enumerate() {
        let b = Object::new(ctx.clone())?;
        b.set("brand", brand)?;
        b.set("version", major)?;
        brands.set(i, b)?;
    }
    let o = Object::new(ctx.clone())?;
    o.set("brands", brands)?;
    o.set("mobile", false)?;
    o.set("platform", "Linux")?;
    Ok(o.into_value())
}

fn zero<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    Ok(Value::new_int(ctx.clone(), 0))
}

/// `navigator.language`, and the default locale of `Intl` (docs/js/intl.md).
const LANGUAGE: &str = "en";

fn language<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    string(ctx, LANGUAGE)
}

/// `navigator.languages`: `[navigator.language]`, frozen, the same object on each read until
/// the list changes (it does not).
fn languages<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    if let Some(v) = bind::kept(ctx, &s, Keep::Languages)? {
        return Ok(v);
    }
    let list = rquickjs::Array::new(ctx.clone())?;
    list.set(0, LANGUAGE)?;
    let list = list.into_value();
    // SAFETY: a live array of this context (JS_FreezeObject does not take it).
    if unsafe { rquickjs::qjs::JS_FreezeObject(ctx.as_raw().as_ptr(), list.as_raw()) } < 0 {
        return Err(rquickjs::Error::Exception);
    }
    bind::keep(ctx, &s, Keep::Languages, list.clone());
    Ok(list)
}

fn on_line<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    Ok(Value::new_bool(ctx.clone(), true))
}

// ---- elements: layout and focus ----

/// `getBoundingClientRect()`: the border box of the last layout, in page coordinates.
pub(crate) fn bounding_rect<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let r = bind::on_node(ctx, this, |d, n| d.border_box(n))?
        .flatten()
        .unwrap_or_default();
    let o = Object::new(ctx.clone())?;
    let (x, y, w, h) = (
        f64::from(r.x),
        f64::from(r.y),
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

/// `getClientRects()`: the border box as the one rect of an element that has a box (from the
/// last layout), else empty. The facade cannot tell a box from none (`display: none` gives a
/// zero-size rect at its place), so a zero-size rect counts as none; pages use the length as a
/// visibility test.
pub(crate) fn client_rects<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let boxed = bind::on_node(ctx, this, |d, n| d.border_box(n))?
        .flatten()
        .is_some_and(|r| r.width > 0.0 || r.height > 0.0);
    let list = rquickjs::Array::new(ctx.clone())?;
    if boxed {
        list.set(0, bounding_rect(ctx, this, args)?)?;
    }
    Ok(list.into_value())
}

pub(crate) fn focus<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    bind::on_node_mut(ctx, this, |d, n| d.focus(n))?;
    undefined(ctx)
}

pub(crate) fn blur<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    bind::on_node_mut(ctx, this, |d, _| d.blur())?;
    undefined(ctx)
}

// ---- forms and selects ----

const CONTROLS: &str = "input,select,textarea,button,fieldset,output,object";

/// A form's controls with their `name` (or `id`).
pub(crate) fn named_controls(d: &dyn Dom, form: NodeHandle) -> Vec<(NodeHandle, Option<String>)> {
    d.query_selector_all(form, CONTROLS)
        .unwrap_or_default()
        .into_iter()
        .map(|e| (e, d.attr(e, "name").or_else(|| d.attr(e, "id"))))
        .collect()
}

/// The `get` trap of the prototype above `HTMLFormElement.prototype`: it sees the names no
/// member, expando or inherited member has. What `Reflect.get(target, key, receiver)` finds
/// is the answer; when that is `undefined` and a control has the name, the control answers
/// (`form.fieldName`), a list when several share it (radio buttons). So a control's name never
/// shadows a member (a browser lets it), and the selector query runs only for a name that
/// nothing else has.
pub(crate) fn form_trap_get<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let (target, key, receiver) = (args.get(0), args.get(1), args.get(2));
    let s = shared(ctx)?;
    let get = bind::kept(ctx, &s, Keep::ReflectGet)?
        .ok_or_else(|| Exception::throw_internal(ctx, "no Reflect.get"))?;
    let found = table::call_fn(
        ctx,
        &get,
        &Value::new_undefined(ctx.clone()),
        &[target, key.clone(), receiver.clone()],
    )?;
    if !found.is_undefined() {
        return Ok(found);
    }
    let name = key.as_string().and_then(|k| k.to_string().ok());
    if let (Some(name), Some(form)) = (name, bind::node_handle(&receiver)) {
        let controls: Vec<NodeHandle> = bind::on_node(ctx, &receiver, |d, _| {
            named_controls(d, form)
                .into_iter()
                .filter(|(_, n)| n.as_deref() == Some(name.as_str()))
                .map(|(e, _)| e)
                .collect()
        })?
        .unwrap_or_default();
        match controls.as_slice() {
            [] => {}
            [one] => return bind::wrap_node(ctx, Some(*one)),
            _ => return wrap_list(ctx, controls),
        }
    }
    Ok(found)
}

pub(crate) fn select_options(d: &dyn Dom, select: NodeHandle) -> Vec<NodeHandle> {
    d.query_selector_all(select, "option").unwrap_or_default()
}

/// The selected option of a single select: the last with `selected`, else the first.
fn selected_index(d: &dyn Dom, select: NodeHandle) -> Option<usize> {
    let options = select_options(d, select);
    options
        .iter()
        .rposition(|&o| d.attr(o, "selected").is_some())
        .or((!options.is_empty()).then_some(0))
}

pub(crate) fn option_value(d: &dyn Dom, option: NodeHandle) -> String {
    d.attr(option, "value").unwrap_or_else(|| {
        let t = d.text(option);
        t.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
    })
}

pub(crate) fn select_value(d: &dyn Dom, select: NodeHandle) -> String {
    let options = select_options(d, select);
    selected_index(d, select)
        .and_then(|i| options.get(i).copied())
        .map(|o| option_value(d, o))
        .unwrap_or_default()
}

/// Selects option `index` of the select (`-1`: none), clearing the others.
fn select_at(
    d: &mut dyn Dom,
    select: NodeHandle,
    index: Option<usize>,
) -> std::result::Result<(), DomError> {
    // Selectedness is not the `selected` attribute, as far as observers go.
    super::mutation::unrecorded(d, |d| {
        for (i, o) in select_options(d, select).into_iter().enumerate() {
            if Some(i) == index {
                d.set_attr(o, "selected", "")?;
            } else {
                d.remove_attr(o, "selected");
            }
        }
        Ok(())
    })
}

pub(crate) fn set_select_value(
    d: &mut dyn Dom,
    select: NodeHandle,
    v: &str,
) -> std::result::Result<(), DomError> {
    let at = select_options(d, select)
        .iter()
        .position(|&o| option_value(d, o) == v);
    select_at(d, select, at)
}

pub(crate) fn selected_index_read(d: &dyn Dom, select: NodeHandle) -> i32 {
    selected_index(d, select).map_or(-1, |i| i as i32)
}

pub(crate) fn set_selected_index(
    d: &mut dyn Dom,
    select: NodeHandle,
    v: &str,
) -> std::result::Result<(), DomError> {
    let i = v
        .trim()
        .parse::<i64>()
        .ok()
        .and_then(|i| usize::try_from(i).ok());
    select_at(d, select, i)
}

/// The select an option belongs to (its nearest `select` ancestor).
fn owner(d: &dyn Dom, option: NodeHandle) -> Option<NodeHandle> {
    d.closest(option, "select").ok().flatten()
}

pub(crate) fn option_selected(d: &dyn Dom, option: NodeHandle) -> bool {
    owner(d, option).is_some_and(|s| {
        let at = selected_index(d, s);
        at.is_some_and(|i| select_options(d, s).get(i) == Some(&option))
    })
}

pub(crate) fn set_option_selected(d: &mut dyn Dom, option: NodeHandle, on: bool) {
    let Some(select) = owner(d, option) else {
        return;
    };
    if on {
        let at = select_options(d, select).iter().position(|&o| o == option);
        let _ = select_at(d, select, at);
    } else {
        super::mutation::unrecorded(d, |d| d.remove_attr(option, "selected"));
    }
}

pub(crate) fn option_index(d: &dyn Dom, option: NodeHandle) -> i32 {
    owner(d, option)
        .and_then(|s| select_options(d, s).iter().position(|&o| o == option))
        .map_or(-1, |i| i as i32)
}

// ---- rows ----

/// The members of phase 3 that are not on nodes; each object's rows are contiguous.
pub(crate) const MEMBERS: &[Member] = &[
    // ---- globals ----
    Member::prop(
        On::WebGlobal,
        c"location",
        Read::Js(location),
        Write::Js(set_href),
    ),
    Member::call(
        On::WebGlobal,
        c"requestAnimationFrame",
        1,
        bind::request_frame,
    ),
    Member::call(On::WebGlobal, c"cancelAnimationFrame", 1, bind::clear_timer),
    // ---- location ----
    Member::prop(
        On::Location,
        c"href",
        Read::Url(|u| u.as_str().to_owned()),
        Write::Js(set_href),
    ),
    Member::get(
        On::Location,
        c"origin",
        Read::Url(|u| u.origin().ascii_serialization()),
    ),
    Member::get(
        On::Location,
        c"protocol",
        Read::Url(|u| format!("{}:", u.scheme())),
    ),
    Member::get(
        On::Location,
        c"host",
        Read::Url(|u| match (u.host_str(), u.port()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_owned(),
            _ => String::new(),
        }),
    ),
    Member::get(
        On::Location,
        c"hostname",
        Read::Url(|u| u.host_str().unwrap_or("").to_owned()),
    ),
    Member::get(
        On::Location,
        c"port",
        Read::Url(|u| u.port().map(|p| p.to_string()).unwrap_or_default()),
    ),
    Member::get(
        On::Location,
        c"pathname",
        Read::Url(|u| u.path().to_owned()),
    ),
    Member::get(
        On::Location,
        c"search",
        Read::Url(|u| match u.query() {
            Some(q) if !q.is_empty() => format!("?{q}"),
            _ => String::new(),
        }),
    ),
    Member::prop(
        On::Location,
        c"hash",
        Read::Url(|u| match u.fragment() {
            Some(f) if !f.is_empty() => format!("#{f}"),
            _ => String::new(),
        }),
        Write::Js(set_hash),
    ),
    Member::call(On::Location, c"assign", 1, assign),
    Member::call(On::Location, c"replace", 1, assign),
    Member::call(On::Location, c"reload", 0, reload),
    Member::call(On::Location, c"toString", 0, to_href),
    // ---- history ----
    Member::get(On::History, c"length", Read::Js(history_length)),
    Member::get(On::History, c"state", Read::Js(history_state)),
    Member::call(On::History, c"pushState", 2, push_state),
    Member::call(On::History, c"replaceState", 2, replace_state),
    Member::call(On::History, c"back", 0, history_back),
    Member::call(On::History, c"go", 0, history_go),
    // ---- storage ----
    Member::call(On::Storage, c"getItem", 1, storage_get),
    Member::call(On::Storage, c"setItem", 2, storage_set),
    Member::call(On::Storage, c"removeItem", 1, storage_remove),
    Member::call(On::Storage, c"clear", 0, storage_clear),
    Member::call(On::Storage, c"key", 1, storage_key),
    Member::get(On::Storage, c"length", Read::Js(storage_length)),
    // ---- navigator ----
    Member::get(On::Navigator, c"userAgent", Read::Js(user_agent)),
    Member::get(On::Navigator, c"appVersion", Read::Js(app_version)),
    Member::get(On::Navigator, c"vendor", Read::Js(vendor)),
    Member::get(On::Navigator, c"platform", Read::Js(platform)),
    Member::get(On::Navigator, c"userAgentData", Read::Js(user_agent_data)),
    Member::get(On::Navigator, c"language", Read::Js(language)),
    Member::get(On::Navigator, c"languages", Read::Js(languages)),
    Member::get(On::Navigator, c"onLine", Read::Js(on_line)),
    // ---- crypto ----
    Member::call(On::Crypto, c"getRandomValues", 1, get_random_values),
    Member::call(On::Crypto, c"randomUUID", 0, random_uuid),
    // ---- CSS ----
    Member::call(On::Css, c"escape", 1, css_escape),
    // ---- XPath: the object is its own expression and empty result ----
    Member::call(On::XPath, c"createExpression", 1, xpath_self),
    Member::call(On::XPath, c"evaluate", 1, xpath_self),
    Member::call(On::XPath, c"iterateNext", 0, xpath_none),
    Member::call(On::XPath, c"snapshotItem", 1, xpath_none),
    Member::get(On::XPath, c"snapshotLength", Read::Js(zero)),
    // ---- the form's trap ----
    Member::call(On::FormTraps, c"get", 3, form_trap_get),
];

/// `location.hash = '#x'`: the fragment changes, nothing loads.
fn set_hash<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, v: Value<'js>) -> Result<()> {
    let h = to_string(v)?;
    let mut u = current(ctx)?;
    u.set_fragment(Some(h.trim_start_matches('#')));
    shared(ctx)?.web.borrow_mut().url = Some(u.into());
    Ok(())
}

/// Makes the objects and defines the globals (after the interfaces exist).
pub(crate) fn install(ctx: &Ctx, s: &Rc<super::Shared>) -> Result<()> {
    let g = ctx.globals();
    table::install(ctx, &g, On::WebGlobal)?;
    let object = |on: On| -> Result<Object> {
        let o = Object::new(ctx.clone())?;
        table::install(ctx, &o, on)?;
        Ok(o)
    };
    bind::keep(ctx, s, Keep::Location, object(On::Location)?.into_value());
    g.set("history", object(On::History)?)?;
    g.set("navigator", object(On::Navigator)?)?;
    g.set("CSS", object(On::Css)?)?;
    g.set("crypto", object(On::Crypto)?)?;
    for (name, session) in [("localStorage", false), ("sessionStorage", true)] {
        g.set(name, make(ctx, Proto::Storage, Data::Storage(session))?)?;
    }
    Ok(())
}

// ---- console ----

fn console<'js>(ctx: &Ctx<'js>, level: LogLevel, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let text: Vec<String> = (0..args.len()).map(|i| to_text(&args.get(i))).collect();
    shared(ctx)?.log(level, text.join(" "));
    undefined(ctx)
}

pub(super) fn console_info<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    console(ctx, LogLevel::Info, args)
}

pub(super) fn console_debug<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    console(ctx, LogLevel::Debug, args)
}

pub(super) fn console_warn<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    console(ctx, LogLevel::Warn, args)
}

pub(super) fn console_error<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    console(ctx, LogLevel::Error, args)
}

/// A console argument as text.
fn to_text(v: &Value) -> String {
    if let Some(s) = v.as_string() {
        return s.to_string().unwrap_or_default();
    }
    match v.get::<Coerced<String>>() {
        Ok(s) => s.0,
        Err(_) => format!("[{}]", v.type_name()),
    }
}
