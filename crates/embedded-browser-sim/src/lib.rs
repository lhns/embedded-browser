//! The simulator's host adapters, shared by its binary and the desktop browser
//! (`crates/embedded-browser-desktop`): [`net::SimNet`], the `Net` over ureq and rustls with
//! WebSocket and EventSource threads.

#[cfg(test)]
mod js_e2e;
pub mod net;
#[cfg(feature = "js")]
mod record;
mod stream;
