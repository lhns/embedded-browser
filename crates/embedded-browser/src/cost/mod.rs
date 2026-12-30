//! The heap ledger (docs/m1/truncate.md): what a page will cost, estimated from what the engine
//! can count. Deterministic: the counts come from the parser, the tree and the computed styles,
//! never from the allocator.
//!
//! A page is cut in two steps. The parse stops when a bound on the parsed and styled tree
//! (`style_cost`) reaches the budget. Once the page's stylesheets are in, the tree is styled
//! and `trim` cuts it where a bound on the laid-out page (`layout_cost`, which knows what is
//! `display: none` and what makes a box) reaches the budget, before anything is laid out.

mod estimate;
mod script;
mod search;
mod write;

pub use estimate::*;
pub(crate) use script::*;
pub(crate) use search::*;
pub(crate) use write::*;
