//! The device loop of the shipping firmware, shared by boards/p4-function-ev-real and
//! boards/s3-real (each includes this file with `#[path]`): Wi-Fi from credentials in NVS,
//! the engine with the QuickJS script host on a PSRAM-stack thread, `EspNet` (HTTP and HTTPS
//! against the certificate bundle; `.local` names resolve through lwIP's mDNS queries), the
//! board's panel (components/eb_board) and GT911 touch.
//!
//! The browser's store is one layer over the SD card (if one mounts) and the `storage` flash
//! partition (ADR 0024); each board's `eb_board_sd_mount` is its slot.
//!
//! **Compile-only**: these images exist so the flash budget is measured on what would ship
//! (docs/plat/firmware-size.md). No board has run them. Everything that could be decided at
//! compile time is read at run time instead (credentials, start page), so nothing on the
//! device path is optimised out of the image.

use std::time::Duration;

use embedded_browser::{Browser, Config, LogLine, Presented};
use embedded_browser_esp::store::{Mounted, SdMount, mount_store, store_secret};
use embedded_browser_esp::touch::{Gt911, TouchTracker};
use embedded_browser_esp::{EspLcdPanel, EspNet, EspNetConfig, HeapReport, spawn_psram};
use embedded_browser_js::{
    DEFAULT_JS_STACK, HostOptions, LARGE_SITES_JS_STACK, QuickJsHost, engine_stack,
};
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::i2c::I2cDriver;
use esp_idf_svc::hal::modem::Modem;
use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};
use esp_idf_svc::sys;
use esp_idf_svc::wifi::{BlockingWifi, ClientConfiguration, Configuration, EspWifi};

// The engine's own bytes, counted (ADR 0030): blocks below the always-internal size sit in
// internal RAM, which `Config::heap_alarm` watches.
embedded_browser::counting_allocator!(
    heap_hooks,
    std::alloc::System,
    sys::CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL as usize
);

/// Shown when NVS has no `url`: a LAN page by its mDNS name over plain HTTP.
const DEFAULT_URL: &str = "http://homeassistant.local:8123/";

unsafe extern "C" {
    /// The board's panel, created and initialised (components/eb_board/eb_board.c).
    fn eb_board_panel_new(
        width: u16,
        height: u16,
        out: *mut sys::esp_lcd_panel_handle_t,
    ) -> sys::esp_err_t;
}

/// The board's SD slot (components/eb_board/eb_board.c).
const SD: SdMount = {
    unsafe extern "C" {
        fn eb_board_sd_mount(
            base: *const std::ffi::c_char,
            total: *mut u64,
            free: *mut u64,
        ) -> sys::esp_err_t;
    }
    eb_board_sd_mount
};

pub struct Board {
    pub name: &'static str,
    pub config: Config,
    /// Rows of the bounce buffer between the PSRAM bands and the panel.
    pub bounce_rows: u16,
    pub modem: Modem<'static>,
    pub touch: I2cDriver<'static>,
    pub touch_address: u8,
    /// The script budgets and JS stack of `HostOptions::large_sites` (180 s per page load; a
    /// runaway page can hang the panel that long), and the engine thread's stack for them
    /// (1 MB, against 768 KB: docs/js/j2-design.md, section 12). Off on the S3.
    pub large_sites: bool,
}

pub fn run(mut board: Board) -> ! {
    println!(
        "eb: {} {}x{}",
        board.name, board.config.width, board.config.height
    );
    let sysloop = EspSystemEventLoop::take().expect("event loop");
    let nvs = EspDefaultNvsPartition::take().expect("nvs partition");
    let settings = Settings::read(&nvs);
    // Before Wi-Fi and the engine thread, on the main task: the secret (the radio's ADC use
    // spoils the RNG's entropy source) and the volumes (formatting the flash partition writes
    // flash, which the engine thread's PSRAM stack must not do).
    board.config.store_secret = store_secret(nvs.clone())
        .map_err(|e| println!("eb: store secret: {e}"))
        .ok();
    let mounted = mount_store(Some(SD), "storage");
    board.config.time_zone = settings.time_zone.clone();
    // The page budget is also checked against the engine's bytes (ADR 0030), and the board's
    // free sizes by capability.
    board.config.heap = Some(heap_hooks());
    board.config.heap_alarm = Some(embedded_browser_esp::heap_alarm);
    board.config.limits.block_cost = embedded_browser_esp::BLOCK_COST;
    board.config.limits.connection_bytes = embedded_browser_esp::CONNECTION_BYTES;
    set_libc_time_zone(&settings.time_zone);
    // Kept for the whole run: dropping it stops Wi-Fi.
    let _wifi = match &settings.wifi {
        Some((ssid, pass)) => wifi(board.modem, sysloop, nvs, ssid, pass)
            .map_err(|e| println!("eb: wifi: {e}"))
            .ok(),
        None => {
            println!("eb: no Wi-Fi credentials in NVS (namespace eb, keys ssid and pass)");
            None
        }
    };

    let mut handle: sys::esp_lcd_panel_handle_t = std::ptr::null_mut();
    let (w, h) = (board.config.width, board.config.height);
    // SAFETY: `handle` is valid for the call; on success it is a new, initialised panel.
    sys::esp!(unsafe { eb_board_panel_new(w, h, &mut handle) }).expect("panel");
    // SAFETY: just created by the board and owned by nothing else.
    let panel = unsafe { EspLcdPanel::from_raw(handle, w, h, board.bounce_rows) }.expect("panel");
    let touch = Gt911::new(board.touch, board.touch_address);
    let config = board.config;
    let url = settings.url;

    let large_sites = board.large_sites;
    let stack = engine_stack(if large_sites {
        LARGE_SITES_JS_STACK
    } else {
        DEFAULT_JS_STACK
    });
    let engine = spawn_psram("engine", stack, move || {
        engine(config, large_sites, panel, touch, &url, &mounted)
    })
    .expect("spawn engine thread");
    engine.join().expect("engine thread panicked");
    unreachable!("the engine loop never returns")
}

/// The device loop; never returns.
fn engine(
    config: Config,
    large_sites: bool,
    mut panel: EspLcdPanel,
    mut touch: Gt911<I2cDriver<'static>>,
    url: &str,
    mounted: &Mounted,
) {
    let net = EspNet::new(EspNetConfig::default()).expect("start HTTP workers");
    let options = if large_sites {
        HostOptions::large_sites(&config.limits)
    } else {
        HostOptions::new(&config.limits)
    };
    let mut browser =
        Browser::with_store(config, net, mounted.open()).with_scripts(QuickJsHost::new(options));
    browser.set_logger(|line: LogLine| println!("eb: log {:?}: {}", line.level, line.message));
    browser.load(url);
    println!("eb: loading {url}; heap {}", HeapReport::now());
    let mut tracker = TouchTracker::default();
    loop {
        // Touch every pass (10-20 ms), the engine's work, then the damage to the panel.
        match tracker.poll(&mut touch) {
            Ok(Some(event)) => browser.touch(event),
            Ok(None) => {}
            Err(e) => println!("eb: touch: {e:?}"),
        }
        let draw = browser.tick();
        if draw {
            match browser.present(&mut panel) {
                Ok(Presented::Done { .. }) => {}
                Ok(Presented::Deferred { retry_ms }) => {
                    std::thread::sleep(Duration::from_millis(retry_ms.into()))
                }
                Err(e) => println!("eb: panel: {e}"),
            }
        } else {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Gives libc the POSIX rule of the zone, so that `Date`'s local time (QuickJS: `localtime_r`)
/// agrees with `Config::time_zone`. Without the zone table (no `js-intl`: the S3) or for an
/// unknown name `TZ` stays unset and `Date` is UTC. Runs before Wi-Fi and the engine thread start.
fn set_libc_time_zone(zone: &str) {
    unsafe extern "C" {
        fn tzset();
    }
    let Some(rule) = embedded_browser_js::posix_tz(zone) else {
        return;
    };
    // SAFETY: before Wi-Fi and the engine thread start, nothing else reads the environment; `tzset` reads TZ.
    unsafe {
        std::env::set_var("TZ", rule);
        tzset();
    }
}

/// Provisioned settings in NVS (namespace `eb`): `ssid`, `pass`, `url`, `tz` (an IANA zone name,
/// `UTC` when absent).
struct Settings {
    wifi: Option<(String, String)>,
    url: String,
    time_zone: String,
}

impl Settings {
    fn read(nvs: &EspDefaultNvsPartition) -> Self {
        let store = EspNvs::<NvsDefault>::new(nvs.clone(), "eb", true)
            .map_err(|e| println!("eb: nvs: {e}"))
            .ok();
        let get = |key: &str| -> Option<String> {
            let mut buf = [0u8; 256];
            let store = store.as_ref()?;
            store
                .get_str(key, &mut buf)
                .ok()
                .flatten()
                .map(str::to_owned)
        };
        Self {
            wifi: get("ssid").map(|ssid| (ssid, get("pass").unwrap_or_default())),
            url: get("url").unwrap_or_else(|| DEFAULT_URL.into()),
            time_zone: get("tz").unwrap_or_else(|| "UTC".into()),
        }
    }
}

fn wifi(
    modem: Modem<'static>,
    sysloop: EspSystemEventLoop,
    nvs: EspDefaultNvsPartition,
    ssid: &str,
    pass: &str,
) -> Result<BlockingWifi<EspWifi<'static>>, sys::EspError> {
    let mut wifi = BlockingWifi::wrap(EspWifi::new(modem, sysloop.clone(), Some(nvs))?, sysloop)?;
    let invalid = || sys::EspError::from_infallible::<{ sys::ESP_ERR_INVALID_ARG }>();
    wifi.set_configuration(&Configuration::Client(ClientConfiguration {
        ssid: ssid.try_into().map_err(|_| invalid())?,
        password: pass.try_into().map_err(|_| invalid())?,
        ..Default::default()
    }))?;
    wifi.start()?;
    wifi.connect()?;
    wifi.wait_netif_up()?;
    let ip = wifi.wifi().sta_netif().get_ip_info()?;
    println!("eb: wifi up, ip {}", ip.ip);
    Ok(wifi)
}
