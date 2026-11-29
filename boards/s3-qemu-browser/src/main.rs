//! The embedded-browser engine on an ESP32-S3 in Espressif's QEMU: load the corpus dashboard,
//! render it to the virtual 800x480 RGB panel, print timings and heap peaks, then `READY`
//! for the screenshot (scripts/qemu-s3-browser.sh).
//!
//! The page comes over HTTP from the host (QEMU user networking, OpenCores Ethernet) when the
//! test script serves it, else from the copy embedded in flash. Serial says which.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use embedded_browser::{Browser, Config, Limits, Net, NetError, ReqId, Request, Response};
use embedded_browser_esp::{EspLcdPanel, EspNet, EspNetConfig, HeapReport, spawn_psram};
use esp_idf_svc::eth::{BlockingEth, EspEth, EthDriver};
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::sys::{self, qemu_rgb};

/// The S3 7" panel size; QEMU's RGB panel allows up to 800x600.
const WIDTH: u16 = 800;
const HEIGHT: u16 = 480;
const ENGINE_STACK: usize = 512 * 1024;
const PAGE: &[u8] = include_bytes!("../../../testpages/dashboard.html");
const FLASH_URL: &str = "flash:///dashboard.html";
/// The host as seen from QEMU's user-mode network (slirp).
const HTTP_URL: &str = "http://10.0.2.2:8000/dashboard.html";

fn main() {
    sys::link_patches();
    println!(
        "eb: s3-qemu-browser {WIDTH}x{HEIGHT}, page {} bytes",
        PAGE.len()
    );
    println!("eb: heap boot: {}", HeapReport::now());

    // Kept alive for the whole run: dropping it stops the interface.
    let eth = ethernet().map_err(|e| println!("eb: ethernet: {e}")).ok();
    let eth_up = eth.is_some();
    let panel = qemu_panel();

    let engine = spawn_psram("engine", ENGINE_STACK, move || run(panel, eth_up))
        .expect("spawn engine thread");
    // The engine thread never returns; `eth` lives as long as main.
    engine.join().expect("engine thread panicked");
    drop(eth);
}

fn run(mut panel: EspLcdPanel, eth_up: bool) {
    let net = EspNet::new(EspNetConfig::default()).expect("start HTTP workers");
    let mut net = FlashNet {
        inner: net,
        next: 0,
        done: VecDeque::new(),
    };
    let url = if eth_up && probe(&mut net) {
        HTTP_URL
    } else {
        FLASH_URL
    };
    println!("eb: loading {url}");

    let mut browser = Browser::new(config(), net);
    let t = Instant::now();
    browser.load(url);
    let deadline = Instant::now() + Duration::from_secs(120);
    while !browser.is_idle() && Instant::now() < deadline {
        if !browser.tick() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    println!(
        "eb: load {} ms, idle {}, url {:?}",
        t.elapsed().as_millis(),
        browser.is_idle(),
        browser.url()
    );
    println!("eb: heap load: {}", HeapReport::now());

    let t = Instant::now();
    let damage = browser.render(&mut panel).expect("draw to panel");
    println!(
        "eb: render {} ms, {} rects, {} px",
        t.elapsed().as_millis(),
        damage.as_slice().len(),
        damage.area()
    );
    println!("eb: heap render: {}", HeapReport::now());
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
            // The 4 MB engine-heap tier: the ledger assumes 2.35 MB fixed, so parses stop early.
            page_heap: 3 << 20,
            ..Limits::default()
        },
        // The rest (tap slop, on-screen keyboard) as on the host.
        ..Config::default()
    }
}

/// Fetch the page once over HTTP to see whether the host serves it.
fn probe(net: &mut FlashNet) -> bool {
    let id = net.fetch(Request::get(HTTP_URL, 1 << 20));
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        match net.poll() {
            Some((done, result)) if done == id => {
                return match result {
                    Ok(r) => {
                        let same = r.body == PAGE;
                        println!(
                            "eb: http probe: status {}, {} bytes, same as flash copy: {same}",
                            r.status,
                            r.body.len()
                        );
                        r.status == 200
                    }
                    Err(e) => {
                        println!("eb: http probe: {e}");
                        false
                    }
                };
            }
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    println!("eb: http probe: timeout");
    false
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
        let result = match request.url.as_str() {
            FLASH_URL => {
                let mut r = Response::new(request.url, 200, PAGE.to_vec());
                r.content_type = Some("text/html".into());
                Ok(r)
            }
            other => Err(NetError::Failed(format!("not in flash: {other}"))),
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

/// QEMU's virtual RGB panel at 16 bpp.
fn qemu_panel() -> EspLcdPanel {
    let mut handle: qemu_rgb::esp_lcd_panel_handle_t = std::ptr::null_mut();
    let cfg = qemu_rgb::esp_lcd_rgb_qemu_config_t {
        width: WIDTH.into(),
        height: HEIGHT.into(),
        bpp: qemu_rgb::esp_lcd_rgb_qemu_bpp_t_RGB_QEMU_BPP_16,
    };
    // SAFETY: creates and initialises the panel; the handle is valid for the program's life.
    unsafe {
        sys::esp!(qemu_rgb::esp_lcd_new_rgb_qemu(&cfg, &mut handle)).expect("QEMU RGB panel");
        sys::esp!(qemu_rgb::esp_lcd_panel_reset(handle)).expect("panel reset");
        sys::esp!(qemu_rgb::esp_lcd_panel_init(handle)).expect("panel init");
    }
    // The bindings module declares its own copy of the handle type.
    EspLcdPanel::new(handle as sys::esp_lcd_panel_handle_t, WIDTH, HEIGHT, 16)
        .expect("bounce buffer")
}
