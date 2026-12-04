# 0024. One storage layer: SD, then flash; RAM is each consumer's own fallback

Status: Accepted (owner, 2026-12-04)
Date: 2026-12-04

## Context
- **Owner decision (2026-12-04):** everything the browser keeps in storage goes on the SD card if one is present, else on a flash partition. "Everything" is the one `BlobStore` of ADR 0010: compiled code (ADR 0018, `jsbc.*`), the HTTP cache, cookies, `localStorage` and IndexedDB. The rule is general, not Home Assistant's.
- The real P4 firmware mounted no store, so Home Assistant's compiled code (7.3 MB) stayed in RAM (34.3 MB against 27.2 MB with a store at 125 entities, docs/js/ha-fit.md).
- **Flash cannot be written from the engine thread.** ESP-IDF aborts a flash write from a task whose stack is in PSRAM, and the engine thread's is (the S3 in QEMU rebooted on the first one, docs/js/j2-design.md section 21). SDMMC does not disable the flash cache, so the card can be used from the engine thread.
- **Fixed-name keys change value** (the HTTP cache's heads, `localStorage`, IndexedDB). A boot without the card writes a new value to flash; the card then comes back with the old one.

## Decision
- **One layer, not a boot-time pick.** `TieredStore` (core, `crates/embedded-browser`, no ESP dependencies) implements `BlobStore` over an ordered list of tiers; every board and the simulator use it. The ESP crate only builds the tiers: the SD card if it mounts, then the `storage` flash partition.
  - `get` and `pin` return the newest copy among the tiers that have the key; stale copies found are removed.
  - `put` goes to the first tier that works, then the key is removed from the others.
  - `remove` goes to all tiers.
  - A failing tier (card pulled: a failed write, or a located copy that cannot be read) is a miss and the next tier answers; the tier is then skipped for reads, writes and removes for 30 s, so a dead card is not asked on every call, and probed again after that. A **full** tier is not a failing one: the card evicts for the put and flash is not tried, so flash wear comes only from a missing or failing card.
- **`put` says what happened** (`Put::{Stored, Full, Failed}`) and takes a **class** (`Cache` < `Code` < `Data`): a full store evicts the lowest class first, least recently used within it, and never an entry of a higher class than the put's. Cache is the HTTP cache; Code is compiled code; Data is `localStorage`, IndexedDB and cookies, which a page expects to persist.
- **Newest wins across boots:** every entry carries a stamp (12-byte header the layer adds and strips). One counter, saved in every tier as a high-water mark a block (1024 stamps) ahead, so a boot continues above every stamp any tier has seen. A `FolderStore` file starts with its class byte.
- **Bounded RAM:** a `FolderStore` keeps at most 1024 files on SD and 512 in flash (`with_max_entries`; the count also bounds an eviction pass, about 100 bytes a file while it runs) and an index of one 16-byte bucket per key it has seen; the layer one 16-byte bucket per key it has located, emptied at 512 keys. With the hash tables' slack (computed from the bucket sizes, not measured on a device) the worst case is 70 KB for both tiers and the layer, at a full SD store (256 MB cap) and a full flash store alike; the cap in bytes does not enter.
- **RAM is not a tier.** A RAM cache in front would spend the memory the store exists to free. Each consumer keeps its own last resort: lazy bodies stay in the JS heap when no store accepts the blob; the HTTP cache just misses.
- **Mounting:** SD first (SDMMC 4-bit, or SPI on boards wired that way; a card with data is never formatted; folder `eb`; cap = half of the card's free space plus what the store already holds, at most 256 MB), then the flash FAT (formatted if empty; cap 7/8 of the volume). Done on the main task, before the engine thread. The flash tier runs on a small thread of its own (`ThreadStore`) that owns its `FolderStore`; the engine thread calls it through a channel (values are copied, at most the cap). The 16 MB boards' partitions: factory 12 MiB (the size gate's budget), `storage` 0x3F0000 (3.9 MiB) as FAT.
- **Any future mapped-code partition (ADR 0023, design B) must come through this layer**, as a tier or a class of it, not as a second path beside it: FAT over wear levelling cannot be mapped (docs/js/flash-code.md), so such a partition would be a raw tier with its own layout behind the same trait.

## Consequences
- With a card, HA's compiled code (7.3 MB) fits; flash alone (about 3.4 MB usable) holds part of it. docs/js/ha-fit.md has the flash-only figures.
- `BlobStore::put` and `put_parts` changed signature (`Class` in, `Put` out): every implementer and caller was updated. Entries written by an earlier layout have no stamp header and are misses (a cache, rebuilt on use).
- **The S3 flash-store reboot (roadmap `plat-defect-s3-flash-store-reboot`):** its recorded likely cause is the flash write from the PSRAM-stack engine thread. The flash tier here never writes from that thread, and the QEMU job (feature `store-fat`) does a write, read and remove from the engine thread through it and requires `eb: store: self-test ok`. The default S3 images still build without `store-fat` (the QEMU board keeps it as a feature); the real S3 board has it on, and that job passes: it logs `eb: store: flash cap 3551744 bytes` and `eb: store: self-test ok` with no reboot (CI run 47328367820), so the S3 keeps its flash tier. The cause is inferred from this fix working, not isolated on silicon.
- Compile-only until a board runs it. The QEMU S3 job shows the flash tier mounting (`eb: store: flash cap ...`); a real card, the LDO, hot unplug and the SDMMC host shared with esp-hosted on the P4 need a board (docs/plat/storage.md).
