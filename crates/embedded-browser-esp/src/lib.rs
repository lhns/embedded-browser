//! ESP-IDF adapters for [`embedded_browser`]: push rendered bands to an `esp_lcd` panel
//! ([`EspLcdPanel`]), fetch over HTTP(S) with `esp_http_client` and the mbedTLS certificate
//! bundle ([`EspNet`]), and turn touch-controller reads into [`TouchEvent`]s ([`touch`]).
//!
//! The engine runs on one thread with a big stack in PSRAM ([`spawn_psram`]); everything
//! here is called from that thread, except the HTTP workers that [`EspNet`] owns.
//!
//! [`TouchEvent`]: embedded_browser::TouchEvent

mod headers;
mod heap;
mod jobs;
mod limits;
mod net;
mod panel;
mod session;
#[cfg(feature = "store-fat")]
pub mod store;
#[cfg(feature = "store-fat")]
mod store_plan;
mod streams;
mod transfer;
pub mod touch;

pub use heap::{
    AlarmLines, BLOCK_COST, CONNECTION_BYTES, HeapRegion, HeapReport, heap_alarm, heap_used,
    set_alarm_lines,
};
pub use net::{EspNet, EspNetConfig};
pub use panel::EspLcdPanel;

use esp_idf_svc::sys;

/// Spawn a thread whose stack is allocated in PSRAM. Internal RAM is too small for the
/// engine's stack (512 KB in the boards) next to DMA buffers and lwIP.
pub fn spawn_psram<F, T>(
    name: &str,
    stack_size: usize,
    f: F,
) -> std::io::Result<std::thread::JoinHandle<T>>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    // esp_pthread_set_cfg applies to threads that the calling thread creates next, so set it
    // for this spawn only and restore the previous config.
    // SAFETY: plain reads and writes of this thread's pthread creation config.
    let previous = unsafe {
        let mut previous = sys::esp_pthread_get_default_config();
        let mut current = previous;
        // ESP_ERR_NOT_FOUND (none set) zeroes `current`; keep the default then.
        if sys::esp_pthread_get_cfg(&mut current) == sys::ESP_OK as sys::esp_err_t {
            previous = current;
        }
        let mut cfg = previous;
        cfg.stack_alloc_caps = sys::MALLOC_CAP_SPIRAM | sys::MALLOC_CAP_8BIT;
        sys::esp!(sys::esp_pthread_set_cfg(&cfg)).map_err(std::io::Error::other)?;
        previous
    };
    let handle = std::thread::Builder::new()
        .name(name.into())
        .stack_size(stack_size)
        .spawn(f);
    // SAFETY: as above.
    unsafe { sys::esp_pthread_set_cfg(&previous) };
    handle
}
