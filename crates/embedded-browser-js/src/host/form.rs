//! `form.submit()`, `form.requestSubmit()` and `el.click()` (with `is_disabled`). Interactive
//! constraint validation is not modelled (`checkValidity` is a stub that says true), so
//! `requestSubmit` never stops on an invalid control.
//! <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-submission-algorithm>

use std::rc::Rc;

use embedded_browser::{Dom, NodeHandle};
use rquickjs::{Ctx, Exception, Result, Value};

use super::Shared;
use super::bind::{self, shared, undefined};
use super::dom_api;
use super::events;
use super::table::Argv;
use super::web;

/// Whether `n` is a submit button: a `<button>` that is not `reset` or `button`, an
/// `<input type=submit|image>`.
fn is_submit_button(d: &dyn Dom, n: NodeHandle) -> bool {
    let kind = d.attr(n, "type").map(|t| t.to_ascii_lowercase());
    match d.tag(n).as_deref() {
        Some("button") => !matches!(kind.as_deref(), Some("reset" | "button")),
        Some("input") => matches!(kind.as_deref(), Some("submit" | "image")),
        _ => false,
    }
}

/// Whether `n` is a disabled form control: its own `disabled`, or inside a disabled
/// `<fieldset>` and not in that fieldset's first `<legend>`.
/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-disabled>
fn is_disabled(d: &dyn Dom, n: NodeHandle) -> bool {
    if !matches!(
        d.tag(n).as_deref(),
        Some("button" | "input" | "select" | "textarea")
    ) {
        return false;
    }
    if d.attr(n, "disabled").is_some() {
        return true;
    }
    let mut child = n;
    while let Some(parent) = d.parent(child) {
        if d.tag(parent).as_deref() == Some("fieldset") && d.attr(parent, "disabled").is_some() {
            let legend =
                (d.children(parent).into_iter()).find(|&c| d.tag(c).as_deref() == Some("legend"));
            if legend != Some(child) {
                return true;
            }
        }
        child = parent;
    }
    false
}

/// Runs `f` with `form` marked as firing its `submit` event: `requestSubmit()` inside a
/// handler of it does nothing, however the event started.
pub(crate) fn while_submitting<T>(
    s: &Rc<Shared>,
    form: NodeHandle,
    f: impl FnOnce() -> Result<T>,
) -> Result<T> {
    s.dom.borrow().submitting.borrow_mut().push(form);
    let r = f();
    s.dom
        .borrow()
        .submitting
        .borrow_mut()
        .retain(|&x| x != form);
    r
}

/// Queues the form's navigation, if the form is in a document (a detached form cannot
/// navigate).
fn submit_now(d: &mut dyn Dom, form: NodeHandle, submitter: Option<NodeHandle>) {
    if d.is_connected(form) {
        let _ = d.submit_form(form, submitter);
    }
}

/// `form.submit()`: no `submit` event, no validation.
pub(crate) fn submit<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    bind::on_node_mut(ctx, this, |d, n| submit_now(d, n, None))?;
    undefined(ctx)
}

/// `form.requestSubmit(submitter?)`: a `submit` event, and the submission unless it is
/// prevented. Called from inside that event's handlers it does nothing.
pub(crate) fn request_submit<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let Some(form) = bind::node_of(this)? else {
        return undefined(ctx);
    };
    let arg = args.get(0);
    let mut button = None;
    if !arg.is_undefined() && !arg.is_null() {
        let checked = match bind::node_of(&arg) {
            Ok(Some(_)) => bind::on_node(ctx, &arg, |d, n| {
                (
                    n,
                    is_submit_button(d, n),
                    dom_api::form_of(d, n) == Some(form),
                )
            })?,
            _ => None,
        };
        match checked {
            Some((n, true, true)) => button = Some(n),
            Some((_, true, false)) => {
                return Err(Exception::throw_dom(
                    ctx,
                    "NotFoundError",
                    "requestSubmit: the submitter is not owned by this form",
                ));
            }
            _ => {
                return Err(Exception::throw_type(
                    ctx,
                    "requestSubmit: the submitter is not a submit button",
                ));
            }
        }
    }
    fire_and_submit(ctx, &s, this, form, button.map(|n| (n, arg)))?;
    undefined(ctx)
}

/// Fires `submit` at `form` (`this`), with the button (its handle and wrapper) as submitter,
/// and submits unless it was prevented. Does nothing for a form outside the document or one
/// that is already firing its `submit` event.
fn fire_and_submit<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    this: &Value<'js>,
    form: NodeHandle,
    button: Option<(NodeHandle, Value<'js>)>,
) -> Result<()> {
    if bind::on_node(ctx, this, |d, n| d.is_connected(n))? != Some(true)
        || s.dom.borrow().submitting.borrow().contains(&form)
    {
        return Ok(());
    }
    let submitter = match &button {
        Some((_, w)) => w.clone(),
        None => Value::new_null(ctx.clone()),
    };
    let fired = while_submitting(s, form, || events::fire_submit(ctx, s, form, submitter));
    if !fired? {
        let button = button.map(|b| b.0);
        bind::on_node_mut(ctx, this, |d, n| submit_now(d, n, button))?;
    }
    Ok(())
}

/// `el.click()`: a `click` event, then what the click does for a submit button (its form's
/// submission) or a link (the navigation). Other elements only get the event: a checkbox does
/// not toggle.
pub(crate) fn click<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let Some(node) = bind::node_of(this)? else {
        return undefined(ctx);
    };
    // A disabled control does nothing, and an element does not click inside its own click.
    if bind::on_node(ctx, this, is_disabled)? == Some(true)
        || s.dom.borrow().clicking.borrow().contains(&node)
    {
        return undefined(ctx);
    }
    s.dom.borrow().clicking.borrow_mut().push(node);
    let prevented = events::fire_click(ctx, &s, node);
    s.dom.borrow().clicking.borrow_mut().retain(|&x| x != node);
    if prevented? {
        return undefined(ctx);
    }
    enum Act {
        Submit(NodeHandle),
        Go(String),
        Nothing,
    }
    let act = bind::on_node(ctx, this, |d, n| {
        if is_submit_button(d, n) {
            return dom_api::form_of(d, n).map_or(Act::Nothing, Act::Submit);
        }
        let own_window = d
            .attr(n, "target")
            .is_none_or(|t| t.is_empty() || t.eq_ignore_ascii_case("_self"));
        match (d.tag(n).as_deref(), d.attr(n, "href")) {
            (Some("a" | "area"), Some(href)) if own_window => Act::Go(href),
            _ => Act::Nothing,
        }
    })?;
    match act {
        Some(Act::Submit(form)) => {
            let owner = bind::wrap_node(ctx, Some(form))?;
            fire_and_submit(ctx, &s, &owner, form, Some((node, this.clone())))?;
        }
        Some(Act::Go(href)) => web::go(ctx, &href)?,
        _ => {}
    }
    undefined(ctx)
}
