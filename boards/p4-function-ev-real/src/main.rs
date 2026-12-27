//! The P4 firmware as it would ship, for the ESP32-P4 Function-EV (1024x600 MIPI-DSI panel,
//! GT911 touch, 32 MB PSRAM, 16 MB flash, Wi-Fi through esp-hosted on the ESP32-C6).
//! Compile-only: built and size-gated in CI (docs/plat/firmware-size.md), never run (H1).

#[path = "../../shared-real/app.rs"]
mod app;
#[path = "../../shared-real/p4_budget.rs"]
mod p4_budget;

use embedded_browser::{Config, Limits, ScriptPolicy};
use embedded_browser_esp::touch::Gt911;
use esp_idf_svc::hal::i2c::{I2cConfig, I2cDriver};
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::hal::units::FromValueType;

fn main() {
    esp_idf_svc::sys::link_patches();
    let p = Peripherals::take().expect("peripherals");
    // GT911 on I2C0: SDA GPIO7, SCL GPIO8 (the Function-EV's touch connector).
    let touch = I2cDriver::new(
        p.i2c0,
        p.pins.gpio7,
        p.pins.gpio8,
        &I2cConfig::new().baudrate(400.kHz().into()),
    )
    .expect("touch I2C");
    app::run(app::Board {
        name: "p4-function-ev-real",
        // The P4 tier: the core's defaults with the page budget of the PSRAM left
        // (shared-real/p4_budget.rs).
        config: Config {
            width: 1024,
            height: 600,
            strip_margin: p4_budget::STRIP_MARGIN,
            limits: Limits {
                page_heap: p4_budget::PAGE_HEAP,
                script_bytes: p4_budget::SCRIPT_BYTES,
                subresource_bytes: p4_budget::SUBRESOURCE_BYTES,
                subresources: p4_budget::SUBRESOURCES,
                ..Limits::default()
            },
            // The owner's default (docs/js/j2-design.md section 0); a board may restrict it.
            scripts: ScriptPolicy::All,
            ..Config::default()
        },
        bounce_rows: 16,
        modem: p.modem,
        touch,
        touch_address: Gt911::<I2cDriver>::ADDRESS,
        large_sites: cfg!(feature = "large-sites"),
    })
}
