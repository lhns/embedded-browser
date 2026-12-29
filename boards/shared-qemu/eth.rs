//! QEMU's OpenCores Ethernet MAC (boards/s3-qemu-browser and boards/p4-qemu-browser include
//! this file with `#[path]`).

use std::time::Instant;

use esp_idf_svc::eth::{BlockingEth, EspEth, EthDriver};
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::sys;

/// DHCP from QEMU's user-mode network.
pub fn ethernet() -> Result<BlockingEth<EspEth<'static, esp_idf_svc::eth::OpenEth>>, sys::EspError>
{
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
