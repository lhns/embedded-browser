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

/// The POSIX `TZ` rule of an IANA zone name (`CET-1CEST,M3.5.0,M10.5.0/3`), for the board to
/// give libc so that `Date`'s own local time (`getHours`, `toString`, via `localtime_r`) agrees
/// with [`embedded_browser::Config::time_zone`]. `None` for an unknown name or a fixed offset,
/// and without feature `js-intl` (no zone table): leave `TZ` unset then. A zone with listed
/// upcoming transitions (Cuba, Gaza) gets its footer rule, which is what follows them.
pub fn posix_tz(zone: &str) -> Option<&'static str> {
    #[cfg(feature = "js-intl")]
    {
        match intl::tz::TimeZone::parse(zone)? {
            intl::tz::TimeZone::Named(z) => Some(z.rule()),
            intl::tz::TimeZone::Offset(_) => None,
        }
    }
    #[cfg(not(feature = "js-intl"))]
    {
        let _ = zone;
        None
    }
}

#[cfg(all(test, feature = "js-intl"))]
mod posix_tz_tests {
    use super::posix_tz;

    #[test]
    fn rules_of_names_links_and_unknowns() {
        assert_eq!(posix_tz("UTC"), Some("UTC0"));
        assert_eq!(
            posix_tz("Europe/Berlin"),
            Some("CET-1CEST,M3.5.0,M10.5.0/3")
        );
        assert_eq!(posix_tz("europe/berlin"), posix_tz("Europe/Berlin"));
        assert_eq!(posix_tz("US/Pacific"), posix_tz("America/Los_Angeles"));
        assert_eq!(posix_tz("Asia/Kolkata"), Some("IST-5:30"));
        assert_eq!(
            posix_tz("Asia/Gaza"),
            Some("EET-2EEST,M3.4.4/50,M10.4.4/50")
        );
        assert_eq!(posix_tz("Europe/Nowhere"), None);
        assert_eq!(posix_tz("+05:00"), None);
        assert_eq!(posix_tz(""), None);
    }
}
