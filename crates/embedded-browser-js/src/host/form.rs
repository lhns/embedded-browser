//! `form.submit()` and `form.requestSubmit()`. Interactive constraint validation is not
//! modelled (`checkValidity` is a stub that says true), so `requestSubmit` never stops on an
//! invalid control.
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
    s.dom.borrow().submitting.borrow_mut().push(form);
    let submitter = match &button {
        Some((_, w)) => w.clone(),
        None => Value::new_null(ctx.clone()),
    };
    let fired = events::fire_submit(ctx, s, form, submitter);
    s.dom
        .borrow()
        .submitting
        .borrow_mut()
        .retain(|&f| f != form);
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
    if events::fire_click(ctx, &s, node)? {
        return undefined(ctx);
    }
    enum Act {
        Submit(NodeHandle),
        Go(String),
        Nothing,
    }
    let act = bind::on_node(ctx, this, |d, n| {
        if is_submit_button(d, n) && d.attr(n, "disabled").is_none() {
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
