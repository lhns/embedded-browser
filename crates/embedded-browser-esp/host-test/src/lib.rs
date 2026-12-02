//! Includes the ESP-free modules of `embedded-browser-esp` that need crates, so they test on
//! the host (the crate itself builds only for the ESP targets).
#![cfg(test)]

#[path = "../../src/headers.rs"]
mod headers;
#[path = "../../src/session.rs"]
mod session;

mod tests;
