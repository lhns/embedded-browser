//! The engine on an ESP32-P4 in Espressif's QEMU, for the HTTPS test only
//! (scripts/qemu-p4-browser.sh): OpenCores Ethernet, the TLS heap probe of
//! boards/shared-qemu/tls.rs, then the dashboard over HTTPS through `EspNet`, rendered into a
//! frame buffer (QEMU's esp32p4 has no panel model); then the WebP test page, whose images
//! the core decodes on the P4 (roadmap `eng-webp-images`); then the JS corpus through the real
//! script host against scripts/qemu-corpus-server.py (boards/shared-qemu/corpus.rs). Prints
//! `eb: done` at the end.

use std::time::{Duration, Instant};

use embedded_browser::{Browser, Config, Limits, LoadStatus};
use embedded_browser_esp::{EspNet, EspNetConfig, HeapReport, spawn_psram};
use embedded_browser_js::{HostOptions, QuickJsHost};
use esp_idf_svc::eth::{BlockingEth, EspEth, EthDriver};
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::sys;

#[path = "../../shared-real/p4_budget.rs"]
mod p4_budget;

// The engine's own bytes, counted (ADR 0030): blocks below the always-internal size sit in
// internal RAM.
embedded_browser::counting_allocator!(
    heap_hooks,
    std::alloc::System,
    sys::CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL as usize
);
#[path = "../../shared-qemu/tls.rs"]
mod tls;
#[path = "../../shared-qemu/corpus.rs"]
mod corpus;

const WIDTH: u16 = 1024;
const HEIGHT: u16 = 600;
const URL: &str = "https://10.0.2.2:8443/dashboard.html";
const WEBP_URL: &str = "https://10.0.2.2:8443/webp.html";
const ENGINE_STACK: usize = 768 * 1024;

fn main() {
    sys::link_patches();
    qemu_psram();
    println!("eb: p4-qemu-browser {WIDTH}x{HEIGHT}");
    println!("eb: heap boot: {}", HeapReport::now());
    // Kept alive for the whole run: dropping it stops the interface.
    let eth = ethernet().expect("ethernet");
    spawn_psram("engine", ENGINE_STACK, run)
        .expect("spawn engine thread")
        .join()
        .expect("engine thread panicked");
    drop(eth);
    println!("eb: done");
}

fn run() {
    let mut net = EspNet::new(EspNetConfig::default()).expect("start HTTP workers");
    tls::probe(&mut net, &tls::URLS);
    // After the engine stack, EspNet's workers and the TLS fetches (their buffers freed): what
    // the page budget's arithmetic takes before the page (shared-real/p4_budget.rs).
    println!("eb: heap after tls: {}", HeapReport::now());
    let config = Config {
        width: WIDTH,
        height: HEIGHT,
        strip_margin: p4_budget::STRIP_MARGIN,
        limits: Limits {
            page_heap: p4_budget::PAGE_HEAP,
            script_bytes: p4_budget::SCRIPT_BYTES,
            subresource_bytes: p4_budget::SUBRESOURCE_BYTES,
            subresources: p4_budget::SUBRESOURCES,
            block_cost: embedded_browser_esp::BLOCK_COST,
            connection_bytes: embedded_browser_esp::CONNECTION_BYTES,
            ..Limits::default()
        },
        // The page budget is also checked against the engine's bytes (ADR 0030), and the
        // board's free sizes by capability.
        heap: Some(heap_hooks()),
        heap_alarm: Some(embedded_browser_esp::heap_alarm),
        ..Config::default()
    };
    // QEMU is slow, so the script budgets are ten times the design's, as on the S3.
    let mut options = HostOptions::new(&config.limits);
    options.script_ms *= 10;
    options.callback_ms *= 10;
    options.load_ms *= 10;
    let mut browser = Browser::new(config, net).with_scripts(QuickJsHost::new(options));
    let t = Instant::now();
    browser.load(URL);
    let deadline = Instant::now() + Duration::from_secs(300);
    while !browser.is_idle() && Instant::now() < deadline {
        if !browser.tick() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    println!("eb: try {URL}: {:?}", browser.load_status());
    if *browser.load_status() == LoadStatus::Loaded {
        println!("eb: loading {URL}");
    }
    println!(
        "eb: load {} ms, heap {}",
        t.elapsed().as_millis(),
        HeapReport::now()
    );
    let t = Instant::now();
    let mut fb = vec![0u16; usize::from(WIDTH) * usize::from(HEIGHT)];
    let damage = browser.render_raw(&mut fb, usize::from(WIDTH));
    // A digest of the frame, so a blank render shows.
    let distinct = {
        let mut seen = std::collections::BTreeSet::new();
        fb.iter().step_by(97).for_each(|p| {
            seen.insert(*p);
        });
        seen.len()
    };
    println!(
        "eb: render {} ms, {} px, {distinct} distinct colours sampled",
        t.elapsed().as_millis(),
        damage.area()
    );

    // WebP decoded on the P4: every image of the page shown, none grey.
    let t = Instant::now();
    browser.load(WEBP_URL);
    let deadline = Instant::now() + Duration::from_secs(300);
    while !browser.is_idle() && Instant::now() < deadline {
        if !browser.tick() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    browser.render_raw(&mut fb, usize::from(WIDTH));
    let (shown, grey) = browser.image_counts();
    println!(
        "eb: images {WEBP_URL}: {shown} shown, {grey} grey, {} ms",
        t.elapsed().as_millis()
    );

    // The JS corpus on live connections, drawn into the same frame buffer.
    let mut render = |b: &mut Browser<EspNet, embedded_browser::NoStore, QuickJsHost>| {
        !b.render_raw(&mut fb, usize::from(WIDTH)).is_empty()
    };
    corpus::run(&mut browser, &mut render);
}

/// QEMU's OpenCores Ethernet MAC, DHCP from QEMU's user-mode network.
fn ethernet() -> Result<BlockingEth<EspEth<'static, esp_idf_svc::eth::OpenEth>>, sys::EspError> {
    let peripherals = Peripherals::take()?;
    let sysloop = EspSystemEventLoop::take()?;
    let driver = EthDriver::new_openeth(peripherals.mac, &Default::default(), sysloop.clone())?;
    let mut eth = BlockingEth::wrap(EspEth::wrap(driver)?, sysloop)?;
    let t = Instant::now();
    eth.start()?;
    eth.wait_netif_up()?;
    let ip = eth.eth().netif().get_ip_info()?;
    println!(
        "eb: ethernet up in {} ms, ip {}",
        t.elapsed().as_millis(),
        ip.ip
    );
    Ok(eth)
}

/// QEMU's esp32p4 has a plain-RAM PSRAM window at 0x48000000 but fails the chip probe, so
/// ESP-IDF boots without PSRAM (SPIRAM_IGNORE_NOTFOUND): add 32 MB of the window to the heap,
/// as boards/p4-function-ev does with its `qemu` feature.
fn qemu_psram() {
    // esp_heap_caps_init.h is not in esp-idf-sys's bindings.
    unsafe extern "C" {
        fn heap_caps_add_region(start: isize, end: isize) -> sys::esp_err_t;
    }
    const BASE: isize = 0x4800_0000;
    const SIZE: isize = 32 << 20;
    // SAFETY: emulator only, where this window is RAM nothing else uses.
    unsafe {
        if sys::heap_caps_get_total_size(sys::MALLOC_CAP_SPIRAM) == 0 {
            sys::esp!(heap_caps_add_region(BASE, BASE + SIZE)).expect("add PSRAM heap");
            sys::heap_caps_malloc_extmem_enable(sys::CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL as _);
            println!("eb: qemu: added {} MB PSRAM heap at {BASE:#x}", SIZE >> 20);
        }
    }
}
