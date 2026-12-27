//! The S3 firmware as it would ship, for an ESP32-S3 7" board (800x480 16-bit RGB panel,
//! GT911 touch, 8 MB octal PSRAM, 16 MB flash; pins of the Sunton ESP32-8048S070, unverified).
//! Compile-only: built and size-gated in CI (docs/plat/firmware-size.md), never run.

#[path = "../../shared-real/app.rs"]
mod app;
#[path = "../../shared-real/s3_budget.rs"]
mod s3_budget;

use embedded_browser::{Config, Limits, ScriptPolicy};
use embedded_browser_esp::touch::Gt911;
use esp_idf_svc::hal::i2c::{I2cConfig, I2cDriver};
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::hal::units::FromValueType;

const WIDTH: u16 = 800;
const HEIGHT: u16 = 480;

fn main() {
    esp_idf_svc::sys::link_patches();
    let p = Peripherals::take().expect("peripherals");
    // GT911 on I2C0: SDA GPIO19, SCL GPIO20.
    let touch = I2cDriver::new(
        p.i2c0,
        p.pins.gpio19,
        p.pins.gpio20,
        &I2cConfig::new().baudrate(400.kHz().into()),
    )
    .expect("touch I2C");
    app::run(app::Board {
        name: "s3-real",
        config: config(),
        bounce_rows: 16,
        modem: p.modem,
        touch,
        touch_address: Gt911::<I2cDriver>::ADDRESS,
        large_sites: false,
    })
}

/// The S3 tier (shared-real/s3_budget.rs), as boards/s3-qemu-browser.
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
            ..Limits::default()
        },
        // The owner's default (docs/js/j2-design.md section 0); a board may restrict it.
        scripts: ScriptPolicy::All,
        ..Config::default()
    }
}
