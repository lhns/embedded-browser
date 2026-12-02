//! The HTTPS test's measurements (boards/s3-qemu-browser and boards/p4-qemu-browser include
//! this file): one fetch at a time straight through [`EspNet`], with the heap's low-water mark
//! over just that fetch (ESP-IDF's local minimum-free monitor). The plain-HTTP fetch of the
//! same page is the baseline; the `.local` fetch checks that lwIP resolves mDNS names (the job
//! runs a responder in the container).

use std::time::{Duration, Instant};

use embedded_browser::{Net, Request};
use embedded_browser_esp::EspNet;
use esp_idf_svc::sys;

/// Plain HTTP (the baseline), HTTPS by IP, HTTPS by mDNS name; the job's servers on the host.
pub const URLS: [&str; 3] = [
    "http://10.0.2.2:8000/dashboard.html",
    "https://10.0.2.2:8443/dashboard.html",
    "https://eb-test.local:8443/dashboard.html",
];

pub fn probe(net: &mut EspNet, urls: &[&str]) {
    for url in urls {
        fetch(net, url);
    }
}

fn free(caps: u32) -> (usize, usize) {
    // SAFETY: plain queries of the allocator's statistics.
    unsafe {
        (
            sys::heap_caps_get_free_size(caps),
            sys::heap_caps_get_minimum_free_size(caps),
        )
    }
}

fn fetch(net: &mut EspNet, url: &str) {
    let (int_free, _) = free(sys::MALLOC_CAP_INTERNAL);
    let (ps_free, _) = free(sys::MALLOC_CAP_SPIRAM);
    // SAFETY: resets the heaps' minimum-free marks to now until the matching stop.
    sys::esp!(unsafe { sys::heap_caps_monitor_local_minimum_free_size_start() })
        .expect("heap monitor");
    let t = Instant::now();
    let id = net.fetch(Request::get(url, 512 << 10));
    let result = loop {
        match net.poll() {
            Some((done, result)) if done == id => break Some(result),
            Some(_) => {}
            None if t.elapsed() > Duration::from_secs(90) => break None,
            None => std::thread::sleep(Duration::from_millis(1)),
        }
    };
    let ms = t.elapsed().as_millis();
    let (_, int_min) = free(sys::MALLOC_CAP_INTERNAL);
    let (_, ps_min) = free(sys::MALLOC_CAP_SPIRAM);
    // SAFETY: ends the monitor started above.
    unsafe { sys::heap_caps_monitor_local_minimum_free_size_stop() };
    let outcome = match result {
        Some(Ok(r)) => format!("{} {} bytes", r.status, r.body.len()),
        Some(Err(e)) => format!("error {e:?}"),
        None => "timeout".into(),
    };
    // Peaks above the use before the fetch, in bytes: what this connection needed.
    println!(
        "eb: tls fetch {url}: {outcome} in {ms} ms; internal peak +{} B (free before {} B), \
         psram peak +{} B",
        int_free.saturating_sub(int_min),
        int_free,
        ps_free.saturating_sub(ps_min)
    );
}
