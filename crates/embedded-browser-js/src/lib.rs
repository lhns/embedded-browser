//! JavaScript for embedded-browser: QuickJS-ng behind a small trait so a Rust engine can
//! replace it later, the script host the core calls ([`QuickJsHost`]), plus (features
//! `harness`, `bench`) the M0 page runner and the device measurement suite.

use std::time::Duration;

mod alloc;
#[cfg(feature = "js-code-census")]
pub mod census;
#[cfg(feature = "js-lazy-functions")]
mod code_cache;
mod host;
#[cfg(feature = "js-intl")]
pub(crate) mod intl;
#[cfg(feature = "js-lazy-functions")]
pub mod lazy;
mod quickjs;
#[cfg(all(test, feature = "js-intl"))]
mod testalloc;
mod zone;

#[cfg(feature = "bench")]
pub mod bench;
#[cfg(feature = "harness")]
pub mod harness;
/// A `Net` that replays a corpus item's fixtures (tests, `tools/measure`).
#[cfg(any(test, feature = "replay"))]
pub mod replay;

pub use host::{
    DEFAULT_JS_STACK, HostOptions, LARGE_SITES_JS_STACK, QuickJsHost, engine_stack,
    local_storage_entry,
};
pub use quickjs::QuickJs;

/// Resource limits of one engine instance.
#[derive(Debug, Clone)]
pub struct Limits {
    /// Heap cap in bytes (the engine's own accounting).
    pub memory: usize,
    /// Native stack the engine may use for recursion, in bytes.
    pub stack: usize,
    /// Each compile or run call is interrupted after this long. The interrupt is uncatchable
    /// by the script.
    pub time: Option<Duration>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            memory: 4 << 20,
            stack: 256 << 10,
            time: None,
        }
    }
}

/// The allocator's view of the engine's heap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Heap {
    pub current: usize,
    pub peak: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The thrown value as `Name: message`, or a fixed text when the value is null (out of
    /// memory while allocating the error itself).
    Js(String),
    /// The engine could not be set up or a call was invalid.
    Engine(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Js(s) | Error::Engine(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for Error {}

pub trait Engine: Sized {
    /// A compiled, not yet run script; cannot outlive its engine.
    type Script<'e>
    where
        Self: 'e;

    /// A runtime with a full context (all intrinsics).
    fn new(limits: &Limits) -> Result<Self, Error>;
    /// Engine name and version, e.g. `QuickJS-ng 0.16.2`.
    fn name() -> String;
    /// Compiles a classic script without running it.
    fn compile<'e>(&'e self, name: &str, source: &str) -> Result<Self::Script<'e>, Error>;
    /// Serialises a script as bytecode without retained source (line info is kept).
    fn to_bytecode(&self, script: &Self::Script<'_>) -> Result<Vec<u8>, Error>;
    /// Loads bytecode from `to_bytecode`. (`&self` is the engine the script belongs to, hence
    /// the lint allow.)
    ///
    /// # Safety
    ///
    /// The engine does not validate bytecode: malformed or foreign bytes can read and write out
    /// of bounds. `bytes` must be the unmodified output of `to_bytecode` from this build of the
    /// engine (a cache must key entries by build and check their integrity).
    #[allow(clippy::wrong_self_convention)]
    unsafe fn from_bytecode<'e>(&'e self, bytes: &[u8]) -> Result<Self::Script<'e>, Error>;
    /// Runs the script, then drains pending promise jobs.
    fn run(&self, script: Self::Script<'_>) -> Result<(), Error>;
    /// Compiles and runs, returning the completion value as a string.
    fn eval(&self, name: &str, source: &str) -> Result<String, Error>;
    fn heap(&self) -> Heap;
    fn reset_peak(&self);
}

/// Whether `zone` is a time zone for `Date` and `Intl` (ADR 0032), which use UTC otherwise:
/// with feature `js-intl` an IANA name or a UTC offset, without it a POSIX TZ rule (one with
/// daylight time needs its rule: `EST5EDT` alone is not a zone) or `UTC`. For an embedder to
/// warn about a misconfigured zone.
pub fn time_zone_known(zone: &str) -> bool {
    zone::known(zone)
}
