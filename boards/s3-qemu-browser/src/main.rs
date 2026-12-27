//! The embedded-browser engine on an ESP32-S3 in Espressif's QEMU: load the corpus dashboard,
//! render it to the virtual 800x480 RGB panel, print timings and heap peaks, then `READY`
//! for the screenshot (scripts/qemu-s3-browser.sh).
//!
//! The page comes over HTTP from the host (QEMU user networking, OpenCores Ethernet) when the
//! test script serves it, else from the copy embedded in flash. Serial says which.

#[path = "../../shared-real/s3_budget.rs"]
mod s3_budget;

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use embedded_browser::{
    BlobStore, Browser, Config, Limits, LoadStatus, Message, Net, NetError, Presented, ReqId,
    Request, Response, ScriptHost, StreamEvent, StreamKind,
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

    // On the main task: mounting formats a fresh partition, a flash write (embedded-browser-esp
    // store.rs). QEMU has no SD slot, so the log shows the flash tier alone.
    // Both on the main task: the secret is an NVS write and the mount can format flash, which
    // the engine thread's PSRAM stack must not do.
    let secret = store_secret();
    let mounted = mount();
    let engine = spawn_psram("engine", ENGINE_STACK, move || {
        run(panel, eth_up, &mounted, secret)
    })
    .expect("spawn engine thread");
    // The engine thread never returns; `eth` lives as long as main.
    engine.join().expect("engine thread panicked");
    drop(eth);
}

fn run(
    mut panel: EspLcdPanel,
    eth_up: bool,
    mounted: &Mounted,
    secret: Option<embedded_browser::StoreSecret>,
) {
    #[cfg_attr(not(feature = "https-test"), allow(unused_mut))]
    let mut net = EspNet::new(EspNetConfig::default()).expect("start HTTP workers");
    #[cfg(feature = "https-test")]
    if eth_up {
        tls::probe(&mut net, &tls::URLS);
    }
    let net = FlashNet {
        inner: net,
        next: 0,
        done: VecDeque::new(),
    };
    let config = Config {
        store_secret: secret,
        ..config()
    };
    let browser = Browser::with_store(config, net, opened(mounted));
    #[cfg(feature = "js")]
    let mut browser = js::with_scripts(browser);
    #[cfg(not(feature = "js"))]
    let mut browser = browser;
    // The JS corpus against the live server (scripts/qemu-corpus-server.py), before the dashboard.
    #[cfg(feature = "js-corpus")]
    {
        let mut render = |b: &mut Browser<FlashNet, Store, embedded_browser_js::QuickJsHost>| {
            matches!(b.present(&mut panel), Ok(Presented::Done { damage, .. }) if !damage.is_empty())
        };
        corpus::run(&mut browser, &mut render);
    }
    let t = Instant::now();
    // Over the network if the host serves the page, else the copy in flash. `eb: loading`
    // names the page that ends up shown (the QEMU script checks it). Not in the corpus run,
    // which has no server on port 8000.
    let mut url = FLASH_URL;
    if eth_up && !cfg!(feature = "js-corpus") {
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

/// The browser's store: with `store-fat`, the layer of ADR 0024 (QEMU has no SD slot, so its one
/// tier is the `storage` partition; the run's log says so: `eb: store: flash cap ...`), else none.
#[cfg(feature = "store-fat")]
type Store = embedded_browser::TieredStore;
#[cfg(feature = "store-fat")]
type Mounted = embedded_browser_esp::store::Mounted;
#[cfg(feature = "store-fat")]
fn mount() -> Mounted {
    embedded_browser_esp::store::mount_store(None, "storage")
}

/// The store, after a write, a read and a remove from this (the engine) thread: the flash write
/// that rebooted the S3 when it came from here (plat-defect-s3-flash-store-reboot) now happens
/// on the store's own thread. The log line is the QEMU job's evidence.
#[cfg(feature = "store-fat")]
fn opened(mounted: &Mounted) -> Store {
    use embedded_browser::{BlobStore, Class};
    let mut store = mounted.open();
    let value = [0x5a_u8; 8192];
    let ok = store.put("selftest", &value, Class::Cache).stored()
        && store.get("selftest").as_deref() == Some(&value[..]);
    store.remove("selftest");
    // Survives the run: the reboot check expects it in the index at the next mount.
    let _ = store.put("keep", b"kept across reboots", Class::Cache);
    println!("eb: store: self-test {}", if ok { "ok" } else { "FAILED" });
    store
}

#[cfg(not(feature = "store-fat"))]
fn opened(mounted: &Mounted) -> Store {
    mounted.open()
}

#[cfg(not(feature = "store-fat"))]
type Store = embedded_browser::NoStore;
#[cfg(not(feature = "store-fat"))]
struct Mounted;
#[cfg(not(feature = "store-fat"))]
impl Mounted {
    fn open(&self) -> Store {
        embedded_browser::NoStore
    }
}
#[cfg(not(feature = "store-fat"))]
fn mount() -> Mounted {
    Mounted
}

/// With `store-fat`, the device's store secret (made at the first boot, kept in NVS).
fn store_secret() -> Option<embedded_browser::StoreSecret> {
    #[cfg(feature = "store-fat")]
    {
        let nvs = esp_idf_svc::nvs::EspDefaultNvsPartition::take().ok()?;
        embedded_browser_esp::store::store_secret(nvs).ok()
    }
    #[cfg(not(feature = "store-fat"))]
    None
}

// The engine's own bytes, counted (ADR 0030): blocks below the always-internal size sit in
// internal RAM.
embedded_browser::counting_allocator!(
    heap_hooks,
    std::alloc::System,
    sys::CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL as usize
);

/// The S3 tier (shared-real/s3_budget.rs).
fn config() -> Config {
    Config {
        width: WIDTH,
        height: HEIGHT,
        band_height: 32,
        strip_margin: s3_budget::STRIP_MARGIN,
        limits: Limits {
            document_bytes: s3_budget::DOCUMENT_BYTES,
            subresource_bytes: s3_budget::SUBRESOURCE_BYTES,
            image_bytes: s3_budget::IMAGE_BYTES,
            image_pixels: u64::from(WIDTH) * u64::from(HEIGHT),
            subresources: s3_budget::SUBRESOURCES,
            dom_nodes: s3_budget::DOM_NODES,
            page_heap: s3_budget::PAGE_HEAP,
            js_heap: s3_budget::JS_HEAP,
            block_cost: embedded_browser_esp::BLOCK_COST,
            connection_bytes: embedded_browser_esp::CONNECTION_BYTES,
            ..Limits::default()
        },
        // The page budget is also checked against the engine's bytes (ADR 0030), and the
        // board's free sizes by capability.
        heap: Some(heap_hooks()),
        heap_alarm: Some(embedded_browser_esp::heap_alarm),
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
        // Own ids far above EspNet's and below the core's (`ReqId::CORE`).
        self.next += 1;
        let id = ReqId(1 << 61 | self.next);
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

    // Flash pages have no streams: everything else is EspNet's.
    fn open(&mut self, request: Request, kind: StreamKind) -> Option<ReqId> {
        if request.url.starts_with("flash:") {
            return None;
        }
        self.inner.open(request, kind)
    }

    fn send(&mut self, id: ReqId, message: Message) {
        self.inner.send(id, message);
    }

    fn close(&mut self, id: ReqId, code: u16) {
        self.inner.close(id, code);
    }

    fn poll_stream(&mut self) -> Option<(ReqId, StreamEvent)> {
        self.inner.poll_stream()
    }

    fn held_bytes(&self) -> usize {
        self.inner.held_bytes()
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

/// The HTTPS test's measurements (shared with boards/p4-qemu-browser).
#[cfg(feature = "https-test")]
#[path = "../../shared-qemu/tls.rs"]
mod tls;

/// The JS corpus on live connections (`js-corpus`; shared with boards/p4-qemu-browser).
#[cfg(feature = "js-corpus")]
#[path = "../../shared-qemu/corpus.rs"]
mod corpus;

/// Page scripts in QuickJS-ng (crates/embedded-browser-js): the host on the engine thread,
/// checked with the stack probe page before the dashboard. `js-bench` first runs the
/// measurement suite on its own PSRAM-stack thread with the engine's stack size.
#[cfg(feature = "js")]
mod js {
    use std::time::Duration;

    use embedded_browser::embedded_graphics_core::prelude::Point;
    use embedded_browser::{Browser, LogLine, TouchEvent};
    use embedded_browser_js::{HostOptions, QuickJsHost};

    use super::{FlashNet, Store};

    pub const PROBE_URL: &str = "flash:///stack-probe.html";
    pub const PROBE: &[u8] = include_bytes!("../../../testpages/js/stack-probe.html");

    /// The page's scripts run in QuickJS on the engine thread. QEMU's wall clock runs 5-20x
    /// slower than the chip's, so the time budgets are ten times the design's.
    pub fn with_scripts(
        browser: Browser<FlashNet, Store>,
    ) -> Browser<FlashNet, Store, QuickJsHost> {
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
