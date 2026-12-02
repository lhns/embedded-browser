//! The embedded-browser engine on an ESP32-S3 in Espressif's QEMU: load the corpus dashboard,
//! render it to the virtual 800x480 RGB panel, print timings and heap peaks, then `READY`
//! for the screenshot (scripts/qemu-s3-browser.sh).
//!
//! The page comes over HTTP from the host (QEMU user networking, OpenCores Ethernet) when the
//! test script serves it, else from the copy embedded in flash. Serial says which.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use embedded_browser::{
    BlobStore, Browser, Config, Limits, LoadStatus, Net, NetError, Presented, ReqId, Request,
    Response, ScriptHost,
};
use embedded_browser_esp::{EspLcdPanel, EspNet, EspNetConfig, HeapReport, spawn_psram};
use esp_idf_svc::eth::{BlockingEth, EspEth, EthDriver};
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::sys;

/// The S3 7" panel size; QEMU's RGB panel allows up to 800x600.
const WIDTH: u16 = 800;
const HEIGHT: u16 = 480;
/// The DOM thread (docs/js/j2-design.md, section 12): 54 KB for the engine over the speed
/// corpus, 456 KB for the stack probe page (a click handler recursing to QuickJS's 256 KB
/// limit, then serialising a 200-deep tree there). Parsed pages are at most 256 deep.
const ENGINE_STACK: usize = 768 * 1024;
const PAGE: &[u8] = include_bytes!("../../../testpages/dashboard.html");
const FLASH_URL: &str = "flash:///dashboard.html";
/// The host as seen from QEMU's user-mode network (slirp).
const HTTP_URL: &str = "http://10.0.2.2:8000/dashboard.html";
/// The network page: over TLS from the job's server in the HTTPS test.
#[cfg(not(feature = "https-test"))]
const NET_URL: &str = HTTP_URL;
#[cfg(feature = "https-test")]
const NET_URL: &str = "https://10.0.2.2:8443/dashboard.html";

fn main() {
    sys::link_patches();
    println!(
        "eb: s3-qemu-browser {WIDTH}x{HEIGHT}, page {} bytes",
        PAGE.len()
    );
    println!("eb: heap boot: {}", HeapReport::now());
    #[cfg(feature = "js-bench")]
    js::run(ENGINE_STACK);

    // Kept alive for the whole run: dropping it stops the interface.
    let eth = ethernet().map_err(|e| println!("eb: ethernet: {e}")).ok();
    let eth_up = eth.is_some();
    let panel = EspLcdPanel::qemu_rgb(WIDTH, HEIGHT, 16).expect("QEMU RGB panel");

    let engine = spawn_psram("engine", ENGINE_STACK, move || run(panel, eth_up))
        .expect("spawn engine thread");
    // The engine thread never returns; `eth` lives as long as main.
    engine.join().expect("engine thread panicked");
    drop(eth);
}

fn run(mut panel: EspLcdPanel, eth_up: bool) {
    #[cfg_attr(not(feature = "https-test"), allow(unused_mut))]
    let mut net = EspNet::new(EspNetConfig::default()).expect("start HTTP workers");
    #[cfg(feature = "https-test")]
    if eth_up {
        tls::probe(&mut net);
    }
    let net = FlashNet {
        inner: net,
        next: 0,
        done: VecDeque::new(),
    };
    let browser = Browser::new(config(), net);
    #[cfg(feature = "js")]
    let mut browser = js::with_scripts(browser);
    #[cfg(not(feature = "js"))]
    let mut browser = browser;
    let t = Instant::now();
    // Over the network if the host serves the page, else the copy in flash. `eb: loading`
    // names the page that ends up shown (the QEMU script checks it).
    let mut url = FLASH_URL;
    if eth_up {
        browser.load(NET_URL);
        settle(&mut browser, Duration::from_secs(60));
        println!("eb: try {NET_URL}: {:?}", browser.load_status());
        if *browser.load_status() == LoadStatus::Loaded {
            url = NET_URL;
        }
    }
    println!("eb: loading {url}");
    if url == FLASH_URL {
        browser.load(url);
        settle(&mut browser, Duration::from_secs(120));
    }
    println!(
        "eb: load {} ms, idle {}, url {:?}",
        t.elapsed().as_millis(),
        browser.is_idle(),
        browser.url()
    );
    println!("eb: heap load: {}", HeapReport::now());

    let t = Instant::now();
    // Through the panel backend (ADR 0013): QEMU's panel copies on draw, so it is never busy.
    let damage = match browser.present(&mut panel).expect("draw to panel") {
        Presented::Done { damage, .. } => damage,
        Presented::Deferred { .. } => panic!("the QEMU panel was busy"),
    };
    println!(
        "eb: render {} ms, {} rects, {} px",
        t.elapsed().as_millis(),
        damage.as_slice().len(),
        damage.area()
    );
    println!("eb: heap render: {}", HeapReport::now());
    print_stack("render");
    println!("READY");

    // A device keeps ticking for input, network and timers; here nothing more arrives.
    loop {
        if !browser.tick() {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Sized for the S3's 8 MB PSRAM tier: a small strip margin (the cache is framebuffer-class
/// memory) and caps well under the P4 defaults.
fn config() -> Config {
    Config {
        width: WIDTH,
        height: HEIGHT,
        band_height: 32,
        strip_margin: 64,
        limits: Limits {
            document_bytes: 512 << 10,
            subresource_bytes: 256 << 10,
            image_bytes: 256 << 10,
            image_pixels: u64::from(WIDTH) * u64::from(HEIGHT),
            subresources: 32,
            dom_nodes: 5_000,
            // The 4 MB engine-heap tier: 2 MB keeps every gate page and the fetched articles
            // (cut at 512 KB) at 3.5 MB or less; 3 MB let them reach 4.9 MB. Measured by
            // `measure heap-cap`, whose S3 config must match this one (docs/m1/heap.md).
            page_heap: 2 << 20,
            // Half of `page_heap`, as the 1.5 MB default was of the 3 MB before.
            js_heap: 1 << 20,
            ..Limits::default()
        },
        // The rest (tap slop, on-screen keyboard) as on the host.
        ..Config::default()
    }
}

/// The engine thread's stack use so far: its high-water mark.
fn print_stack(label: &str) {
    // SAFETY: a FreeRTOS query about the calling task; on ESP-IDF the result is in bytes.
    let free = unsafe { sys::uxTaskGetStackHighWaterMark(std::ptr::null_mut()) } as usize;
    println!(
        "eb: stack {label}: {} of {} KB used (high-water mark)",
        ENGINE_STACK.saturating_sub(free) / 1024,
        ENGINE_STACK / 1024
    );
}

/// Tick until the load is done or `limit` has passed.
fn settle<S: BlobStore, H: ScriptHost>(browser: &mut Browser<FlashNet, S, H>, limit: Duration) {
    let deadline = Instant::now() + limit;
    while !browser.is_idle() && Instant::now() < deadline {
        if !browser.tick() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// `flash:` URLs from pages built into the image, everything else through [`EspNet`].
struct FlashNet {
    inner: EspNet,
    next: u64,
    done: VecDeque<(ReqId, Result<Response, NetError>)>,
}

impl Net for FlashNet {
    fn fetch(&mut self, request: Request) -> ReqId {
        if !request.url.starts_with("flash:") {
            return self.inner.fetch(request);
        }
        // Own ids in the top half, so they never collide with EspNet's.
        self.next += 1;
        let id = ReqId(1 << 63 | self.next);
        let page = match request.url.as_str() {
            FLASH_URL => Some(PAGE),
            #[cfg(feature = "js")]
            js::PROBE_URL => Some(js::PROBE),
            _ => None,
        };
        let result = match page {
            Some(page) => {
                let mut r = Response::new(request.url, 200, page.to_vec());
                r.content_type = Some("text/html".into());
                Ok(r)
            }
            None => Err(NetError::Failed(format!("not in flash: {}", request.url))),
        };
        self.done.push_back((id, result));
        id
    }

    fn poll(&mut self) -> Option<(ReqId, Result<Response, NetError>)> {
        self.done.pop_front().or_else(|| self.inner.poll())
    }

    fn cancel(&mut self, id: ReqId) {
        self.done.retain(|(i, _)| *i != id);
        self.inner.cancel(id);
    }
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

/// The HTTPS test's measurements: one fetch at a time straight through [`EspNet`], with the
/// heap's low-water mark over just that fetch (ESP-IDF's local minimum-free monitor). The
/// plain-HTTP fetch of the same page is the baseline; the `.local` fetch checks that lwIP
/// resolves mDNS names (the job runs a responder, which QEMU's user network may not reach).
#[cfg(feature = "https-test")]
mod tls {
    use std::time::{Duration, Instant};

    use embedded_browser::{Net, Request};
    use embedded_browser_esp::EspNet;
    use esp_idf_svc::sys;

    const URLS: [&str; 3] = [
        super::HTTP_URL,
        "https://10.0.2.2:8443/dashboard.html",
        "https://eb-test.local:8443/dashboard.html",
    ];

    pub fn probe(net: &mut EspNet) {
        for url in URLS {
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
}

/// Page scripts in QuickJS-ng (crates/embedded-browser-js): the host on the engine thread,
/// checked with the stack probe page before the dashboard. `js-bench` first runs the
/// measurement suite on its own PSRAM-stack thread with the engine's stack size.
#[cfg(feature = "js")]
mod js {
    use std::time::Duration;

    use embedded_browser::embedded_graphics_core::prelude::Point;
    use embedded_browser::{Browser, LogLine, NoStore, TouchEvent};
    use embedded_browser_js::{HostOptions, QuickJsHost};

    use super::FlashNet;

    pub const PROBE_URL: &str = "flash:///stack-probe.html";
    pub const PROBE: &[u8] = include_bytes!("../../../testpages/js/stack-probe.html");

    /// The page's scripts run in QuickJS on the engine thread. QEMU's wall clock runs 5-20x
    /// slower than the chip's, so the time budgets are ten times the design's.
    pub fn with_scripts(browser: Browser<FlashNet>) -> Browser<FlashNet, NoStore, QuickJsHost> {
        let mut options = HostOptions::new(&super::config().limits);
        options.script_ms *= 10;
        options.callback_ms *= 10;
        options.load_ms *= 10;
        let mut browser = browser.with_scripts(QuickJsHost::new(options));
        browser.set_logger(|line: LogLine| println!("eb: log {:?}: {}", line.level, line.message));
        // The stack's worst case before the dashboard: the probe page, then its tap.
        browser.load(PROBE_URL);
        super::settle(&mut browser, Duration::from_secs(120));
        for _ in 0..10 {
            browser.tick();
        }
        let p = Point::new(50, 50);
        browser.touch(TouchEvent::Down(p));
        browser.touch(TouchEvent::Up(p));
        browser.tick();
        println!(
            "eb: js probe: running {}, heap {} KB",
            browser.host().is_running(),
            browser.host().heap_bytes().unwrap_or(0) / 1024
        );
        super::print_stack("js probe");
        browser
    }

    #[cfg(feature = "js-bench")]
    pub fn run(stack: usize) {
        use embedded_browser_esp::{HeapReport, spawn_psram};
        spawn_psram("js", stack, body)
            .expect("spawn js thread")
            .join()
            .expect("js thread panicked");
        println!("eb: heap js: {}", HeapReport::now());
    }

    /// The measurement suite (docs/js/quickjs-emulated.md). The S3's QEMU runs on wall-clock
    /// time only (its -icount mode hangs), so interrupt cases are kept short as on the P4.
    #[cfg(feature = "js-bench")]
    fn body() {
        use embedded_browser_js::bench::{self, BenchConfig};
        let cfg = BenchConfig {
            sys_heap_used: Some(sys_heap_used),
            runaway_time: std::time::Duration::from_millis(200),
            // Heap figures match the P4's to the byte (same 32-bit layout and accounting), so
            // skip the stripped-bytecode corpus pass: it costs minutes of emulator time.
            stripped: false,
            ..BenchConfig::default()
        };
        bench::run(&cfg, &mut |line| println!("{line}"));
    }

    #[cfg(feature = "js-bench")]
    fn sys_heap_used() -> usize {
        use esp_idf_svc::sys;
        // SAFETY: plain queries of the heap allocator's statistics.
        unsafe {
            sys::heap_caps_get_total_size(sys::MALLOC_CAP_8BIT)
                - sys::heap_caps_get_free_size(sys::MALLOC_CAP_8BIT)
        }
    }
}
