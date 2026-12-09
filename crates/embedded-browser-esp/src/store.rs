//! The browser's one [`BlobStore`](embedded_browser::BlobStore) on the board (feature
//! `store-fat`, ADR 0024): a [`TieredStore`] over the SD card if one mounts, then a
//! wear-levelled FAT volume in a flash partition, each a [`FolderStore`] in a folder `eb`; and
//! the device's store secret in NVS (`Config::store_secret`).
//!
//! The board needs a `data, fat` partition and long file names (`CONFIG_FATFS_LFN_HEAP=y`):
//! keys are up to 37 characters. The SD card is the board's C (`eb_board_sd_mount`, in its
//! `eb_board` component: the SDMMC and LDO setup are macros and headers the Rust bindings do
//! not have); a board without a slot passes `None`.
//!
//! Two steps, because of ESP-IDF's rules about flash: [`mount_store`] runs on the main task
//! (a flash write from a task whose stack is in PSRAM aborts, and the engine thread's is), and
//! [`Mounted::open`] builds the store wherever it is wanted. The flash tier is served by a
//! small thread of its own, so the engine thread never writes flash itself; the SD tier is
//! used directly (SDMMC does not disable the flash cache).
//!
//! Only the volumes mounted at boot are used: a card put in later is used at the next boot, a
//! card pulled out costs its tier (the layer treats failing reads and writes as misses).

use std::ffi::{CString, c_char};
use std::path::Path;

use embedded_browser::{BlobStore, FolderStore, StoreSecret, ThreadStore, TieredStore};
use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs};
use esp_idf_svc::sys::{self, EspError};

use crate::store_plan::{self, Card, Kind, Mounter, Planned, Space};

/// The board's SD mount: mounts the card's FAT at `base` (never formatting it) and fills in
/// the volume's total and free bytes. See `components/eb_board/eb_board.c`.
pub type SdMount =
    unsafe extern "C" fn(base: *const c_char, total: *mut u64, free: *mut u64) -> sys::esp_err_t;

const SD_BASE: &str = "/sdcard";
const FLASH_BASE: &str = "/store";
/// Files the flash tier keeps at most: with the SD tier's 1024 (`FolderStore`'s default) the
/// indexes of both tiers and the layer's are 70 KB at most (computed).
const FLASH_MAX_ENTRIES: usize = 512;
/// Stack of the flash tier's thread: internal RAM, FATFS and the wear levelling run on it.
const FLASH_THREAD_STACK: usize = 16 * 1024;

/// The volumes that mounted, ready to [`open`](Self::open) on any thread.
pub struct Mounted(Vec<Planned>);

/// Mounts the SD card (`sd`, the board's function; `None` for no slot) and the flash partition
/// `flash_label`, and logs what it found. Call on the main task.
pub fn mount_store(sd: Option<SdMount>, flash_label: &str) -> Mounted {
    struct Real<'a>(Option<SdMount>, &'a str);
    impl Mounter for Real<'_> {
        fn sd(&mut self) -> Option<Result<Card, String>> {
            let mount = self.0?;
            let base = CString::new(SD_BASE).expect("no NUL");
            let (mut total, mut free) = (0u64, 0u64);
            // SAFETY: a NUL-terminated string and two integers that outlive the call; the
            // board's function mounts into the VFS for the program's life.
            let err = unsafe { mount(base.as_ptr(), &mut total, &mut free) };
            Some(
                sys::esp!(err)
                    .map(|()| Card {
                        space: Space { total, free },
                        in_store: dir_bytes(&Path::new(SD_BASE).join("eb")),
                    })
                    .map_err(|e| format!("no usable card ({e})")),
            )
        }

        fn flash(&mut self) -> Result<Space, String> {
            mount_flash(self.1, FLASH_BASE).map_err(|e| e.to_string())
        }
    }
    Mounted(store_plan::plan(&mut Real(sd, flash_label), &mut |l| {
        println!("{l}")
    }))
}

impl Mounted {
    /// The store over the mounted volumes, best first; with none, a layer that keeps nothing.
    pub fn open(&self) -> TieredStore {
        let tiers = self
            .0
            .iter()
            .filter_map(|p| -> Option<Box<dyn BlobStore>> {
                match p.kind {
                    Kind::Sd => Some(Box::new(
                        FolderStore::new(format!("{SD_BASE}/eb"), p.cap).with_cluster(p.cluster),
                    )),
                    Kind::Flash => {
                        let (cap, cluster) = (p.cap, p.cluster);
                        let thread = std::thread::Builder::new()
                            .name("eb-store".into())
                            .stack_size(FLASH_THREAD_STACK);
                        ThreadStore::spawn(thread, cap, move || {
                            let store = FolderStore::new(format!("{FLASH_BASE}/eb"), cap)
                                .with_max_entries(FLASH_MAX_ENTRIES)
                                .with_cluster(cluster);
                            // The reboot check in scripts/qemu-s3-browser.sh reads this.
                            println!("eb: store: flash: {} entries at mount", store.len());
                            store
                        })
                        .map_err(|e| println!("eb: store: flash thread: {e}"))
                        .ok()
                        .map(|s| Box::new(s) as _)
                    }
                }
            })
            .collect();
        TieredStore::new(tiers)
    }
}

/// Mounts the FAT partition `label` at `base` (formatting it if it has no file system).
fn mount_flash(label: &str, base: &str) -> Result<Space, EspError> {
    let invalid = || EspError::from_infallible::<{ sys::ESP_ERR_INVALID_ARG }>();
    let label_c = CString::new(label).map_err(|_| invalid())?;
    let base_c = CString::new(base).map_err(|_| invalid())?;
    // SAFETY: a plain C struct; zero is its documented default for every field set here.
    let mut cfg: sys::esp_vfs_fat_mount_config_t = unsafe { core::mem::zeroed() };
    cfg.format_if_mount_failed = true;
    cfg.max_files = 4;
    cfg.allocation_unit_size = store_plan::FLASH_CLUSTER as usize;
    let mut wl: sys::wl_handle_t = -1;
    // SAFETY: NUL-terminated strings and a config that outlive the call; the volume stays
    // mounted for the program's life.
    sys::esp!(unsafe {
        sys::esp_vfs_fat_spiflash_mount_rw_wl(base_c.as_ptr(), label_c.as_ptr(), &cfg, &mut wl)
    })?;
    let (mut total, mut free) = (0u64, 0u64);
    // SAFETY: as above; two integers the call fills.
    sys::esp!(unsafe { sys::esp_vfs_fat_info(base_c.as_ptr(), &mut total, &mut free) })?;
    Ok(Space { total, free })
}

/// The bytes of the files directly in `dir` (the store's folder is flat).
fn dir_bytes(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum()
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
