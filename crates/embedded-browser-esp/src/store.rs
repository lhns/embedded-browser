//! The browser's [`BlobStore`](embedded_browser::BlobStore) on the board (feature
//! `store-fat`): a [`FolderStore`] on a wear-levelled FAT volume in a flash partition, mounted
//! into the VFS, and the device's store secret in NVS (`Config::store_secret`).
//!
//! The board needs a `data, fat` partition and long file names (`CONFIG_FATFS_LFN_HEAP=y`):
//! keys are up to 37 characters. An SD card mounts the same way with
//! `esp_vfs_fat_sdmmc_mount` and the board's pins; flash is the default, SD preferred for
//! churn (ADR 0010).

use std::ffi::CString;

use embedded_browser::{FolderStore, StoreSecret};
use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs};
use esp_idf_svc::sys::{self, EspError};

/// Mounts the FAT partition `label` at `base` (formatting it if it has no file system) and
/// returns a store of at most `cap_bytes` in its `eb` folder.
pub fn mount_flash_store(label: &str, base: &str, cap_bytes: u64) -> Result<FolderStore, EspError> {
    let invalid = || EspError::from_infallible::<{ sys::ESP_ERR_INVALID_ARG }>();
    let label_c = CString::new(label).map_err(|_| invalid())?;
    let base_c = CString::new(base).map_err(|_| invalid())?;
    // SAFETY: a plain C struct; zero is its documented default for every field set here.
    let mut cfg: sys::esp_vfs_fat_mount_config_t = unsafe { core::mem::zeroed() };
    cfg.format_if_mount_failed = true;
    cfg.max_files = 4;
    cfg.allocation_unit_size = 4096;
    let mut wl: sys::wl_handle_t = -1;
    // SAFETY: NUL-terminated strings and a config that outlive the call; the volume stays
    // mounted for the program's life.
    sys::esp!(unsafe {
        sys::esp_vfs_fat_spiflash_mount_rw_wl(base_c.as_ptr(), label_c.as_ptr(), &cfg, &mut wl)
    })?;
    Ok(FolderStore::new(format!("{base}/eb"), cap_bytes))
}

/// The device's secret for the store (`Config::store_secret`): 32 bytes from the hardware RNG
/// with its ADC entropy source on, made at the first boot and kept in NVS (namespace `eb`, key
/// `store_secret`). Call it before Wi-Fi or Bluetooth start.
pub fn store_secret(nvs: EspDefaultNvsPartition) -> Result<StoreSecret, EspError> {
    let nvs = EspNvs::new(nvs, "eb", true)?;
    let mut secret = [0u8; 32];
    if nvs
        .get_blob("store_secret", &mut secret)?
        .is_some_and(|v| v.len() == 32)
    {
        return Ok(StoreSecret(secret));
    }
    // Without the radio on (Ethernet boards, the P4 has none) the RNG has little entropy;
    // the SAR ADC entropy source makes it a true RNG for this read. Call before starting
    // Wi-Fi or Bluetooth, which use the ADC themselves.
    // SAFETY: enable and disable around one fill of the buffer it is given.
    unsafe {
        sys::bootloader_random_enable();
        sys::esp_fill_random(secret.as_mut_ptr().cast(), secret.len());
        sys::bootloader_random_disable();
    }
    nvs.set_blob("store_secret", &secret)?;
    Ok(StoreSecret(secret))
}
