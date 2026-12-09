# Pack store: measurements and design

A store tier that keeps its entries in a few large files, not one file per entry. It sits behind the same `BlobStore` trait as `FolderStore` and is a tier of ADR 0024's `TieredStore`. The format is ADR 0028 (Proposed). This page holds the measurements behind it (2026-12-08), the design, the cheaper steps, and an order to build them in. Nothing here is built yet. The harnesses are in `tools/store-measure` (not in the workspace or CI).

## Short answer

- **Desktop (Windows, Defender on):**
  - **Put.** The app's put costs 7.5–12 ms, not 28 ms. The 28 ms came from the benchmark's data: a file starting with two zero bytes, written in two writes.
  - **First open or read.** Every new file pays again the first time it is opened or read: 8–33 ms in the store's open scan, 26–66 ms on a first read. So the start after a session that wrote 1000 files takes 8–20 s, and 163 s for 5000.
  - **Pack.** One pack segment pays that once per 16 MB, not once per entry (24–270 ms).
  - **Durability.** A synced append costs 68–132 ms. Syncing every Data put on the page thread is an owner decision (section 3, Durability).
- **Boards (FAT on SD):** every lookup reads the directory from its start, one 512-byte sector per read. Nothing caches it: FatFS has a one-sector window and ESP-IDF's SD driver no block cache. Counted on ESP-IDF's own FatFS (not timed on a board), at 1000 files:
  - mounting reads 330 000 sectors (at least 110 000 even if the per-file stat is free);
  - a get reads 220;
  - a put reads 1300.

  At an assumed 0.1–0.5 ms a sector, that is 33–165 s to mount, 22–110 ms a get and 0.13–0.65 s a put. Four times the files is sixteen times the mount's reads.
- **Recommendation:**
  1. Write-behind for the Cache class, with reads overtaking queued writes, on the desktop. Its worker also runs the open scan, which takes the 8–163 s start off the page thread.
  2. A board measurement of the SD.
  3. The pack tier (ADR 0028): it is the fix on the desktop whatever the board shows.

  A persisted index for `FolderStore` alone only moves the desktop's cost from the start to the first gets, so it is a stopgap, not a step on the way.

## 1. The 28 ms put on Windows

**Method.** `FolderStore`, `TieredStore` and plain `std::fs` patterns were timed on this PC's NVMe disk, in `%LOCALAPPDATA%\Temp`, with Defender's real-time protection on.
- Entries are sized as in PR #155's benchmark: 60 % 3 KB, 30 % 24 KB, 10 % 200 KB, 1000 entries per pattern.
- The patterns run interleaved in rotating order over 10 rounds, so the machine's load drift hits all of them alike.
- Other work was running on the machine, so figures move by up to 2× between runs. Ranges are over repeated runs.

| Pattern (1000 new files) | ms per put |
|---|---|
| `fs::write`, new name | 1.9–3.8 |
| `fs::write` to a temporary file, rename to a new name | 7.0–8.4 |
| class byte `0x00`, then the value starting `0x00` (two writes), rename | **24.6–34.3** |
| the same with class byte `0x01`, `0x02`, `0x03` or `0x45` | 7.9–10.4 |
| the same bytes in one write, rename | 7.1–8.7 |
| two writes, `0x00` then `0x00…`, no rename | 21.8 |
| `0x00`, then the `EBT1…` header, then the value (the app's file) | 8.2 |
| `FolderStore::put`, Cache class, value starting `0x00` (PR #155's benchmark) | 17.5–32.6 |
| `FolderStore::put`, Code or Data class | 11.0–13.7 |
| **`TieredStore` over `FolderStore`** (the app's put) | **7.5–11.8** |
| temporary file, `sync_all`, rename | 47 |

The steps of one put in the slow pattern, against class byte `0x01`:

| Step | `0x00` then `0x00…` | `0x01` then `0x00…` |
|---|---|---|
| create | 1.1 ms | 1.0 ms |
| first write (1 byte) | 0.2 ms | 0.2 ms |
| second write (the value) | **16.9 ms** | 0.9 ms |
| close | 0.5 ms | 0.3 ms |
| rename | 5.9 ms | 5.3 ms |

**Explanation.**
- The extra 17 ms sits in the second write, and only when the file it makes starts with two zero bytes. The same bytes in one write cost nothing extra.
- A content check on the write path is the likely cause, most likely Defender's. Defender cannot be switched off on this machine, so this is not isolated.
- PR #155's benchmark puts Cache-class entries (class byte `0x00`) whose test data starts with `0x00`, straight into `FolderStore`. Its put figure is this case: its own code, rerun here twice, gave 22.3 and 32.6 ms.
- The app always puts through `TieredStore`, whose header follows the class byte. Its put is 7.5–11.8 ms: create 1 ms, writes 1 ms, close 0.3 ms, rename 5 ms.
- PR #155's **control** ("the store's own pattern … 28 ms") writes class byte `0x01` and took 8.1–9.3 ms in both reruns. Its 28 ms did not reproduce and stays unexplained; load on the machine at the time is the likeliest cause.

**Every new file pays again at its first open or read.** Files were written in each pattern, then the store was opened three times:

| 1000 files | put | 1st open, per file | 2nd and 3rd open, per file |
|---|---|---|---|
| PR #155's pattern | 17.5–32.6 ms | 7.8–15.4 ms | 0.2–0.3 ms |
| app's pattern (`TieredStore`) | 7.7–11.8 ms | 12.9–19.5 ms | 0.2 ms |

- Both patterns pay the first open, within the machine's noise.
- At 5000 files in the app's pattern, the first open took **163 s** (33 ms a file).
- After a names-only listing (5 ms for 1000 names), the first `fs::read` of each file took 26–66 ms and the second 0.55–1.4 ms. So skipping the open scan moves the cost to each entry's first get, on the page thread.
- The 0.2 ms of a repeated open was measured seconds later in the same run. Whether it holds after a reboot or a Defender update is not tested.
- PR #155's own benchmark opened its 1000 files in 8.1 and 15.4 s here, not the 0.43 s it reports. Its 0.43 s and 1.5 s look like a store already scanned. Its 4096-file cap rests on those figures; at 33 ms a file, 4096 files is over 2 minutes at the first start after a session that filled them.

**A pack file on the same disk:**

| | |
|---|---|
| write 16 MB (one file, appends) | 27–124 ms |
| open it and read 200 random 3 KB ranges, first time | 24–270 ms in all |
| the same, second time | 4.5–6.7 ms in all |
| append 3 KB, no sync | 0.04 ms |
| append 3 KB + `sync_data` (`FlushFileBuffers`) | **68–132 ms** |

The scanner's cost is per file. A pack pays it once per segment, not once per entry. A synced append is costlier than a whole `FolderStore` put, which never syncs.

**No fix PR.** No cheap local change in `FolderStore`'s write path helps the app:
- its put is already the tmp-plus-rename pattern's cost;
- joining the class byte into the header write saves nothing, since the second write already starts with `EBT1`;
- dropping the rename would leave a torn value under the real name after a crash.

The per-file cost belongs to the file system and the scanner.

For PR #155's branch, to correct there, not edited here:
- `store_bench.rs` should put through `TieredStore`.
- `docs/desktop.md`'s put (28 ms → 7.5–12 ms for the app) and open figures (0.43 s → 8–20 s at 1000 files, 163 s at 5000) should change.
- Its control's 28 ms did not reproduce.

**Linux:** not measured here.

## 2. Mount time on the boards' FAT

**Why not QEMU.**
- The repository's QEMU boards and scripts have flash only: `-drive if=mtd`, and `storage.md` lists no slot for `s3-qemu-browser`.
- The flash tier's FAT (3.9 MiB, 4 KB clusters, cap 7/8, at most 512 entries by `FLASH_MAX_ENTRIES`) cannot hold 1000 files.
- QEMU's time is the host's, not the medium's.

A mount's time is the number of sectors FatFS reads, one call each, times the time of one read on the medium. The count is exact on the host; the time needs a board.

**Method (`tools/store-measure/fatsim`).**
- **FatFS:** ESP-IDF v5.5.5's FatFS (`components/fatfs/src`, unchanged) is compiled on the host with the boards' settings: long names on the heap, `FF_MAX_LFN` 64, per-file buffers, no fast seek. Re-entrancy is off; it only adds locks. It runs over a RAM disk that counts `disk_read` and `disk_write` calls.
- **Calls:** it replays what Rust std and ESP-IDF's VFS turn the store's calls into:
  - **mount:**
    - `store_plan`'s `dir_bytes` (readdir, stat each; SD only);
    - `FolderStore::scan` (per file: readdir, stat, open, read 1 byte, close);
    - `TieredStore::new`'s read of `tier.seq`;
  - **get:** open, read, close, then `touch` (open for write, close);
  - **put:** create `~key`, write class byte, header and value, close, rename; on "exists", unlink and rename again.
- **Keys** are as the browser makes them:
  - HTTP cache `<16 hex>.h` and `.b`: 18 characters, 3 directory entries;
  - `jsbc.<32 hex>`: 37 characters, 4 entries;
  - one `jsbc` per five keys.

**What the mount does per file** (read from the source, not run on a board):
- Rust std on `espidf` reads directories with `readdir_r`, and `DirEntry::metadata` stats by path (`lstat`).
- ESP-IDF's VFS keeps the entry's `FILINFO` for a following stat only in `readdir`, not in `readdir_r`. So the stat is an `f_stat`: a search of the directory from its start.
- The std source read is upstream master; the pinned nightly (2026-10-19) is assumed to match.
- `File::open` is another `f_open`, another search, then a read of the file's first sector.
- `diskio_sdmmc.c` calls `sdmmc_read_sectors` directly, so every search reads the directory from the card again.
- **The `lstat` question is settled for the flash tier:** the S3 QEMU job boots twice on one flash image and the second mount logs `eb: store: flash: N entries at mount` with N above 0 (2 on the first run), so `DirEntry::metadata` works there and the index survives a reboot. The SD tier uses the same std and VFS code but is not run; it needs a board. The floor of the mount's cost, open alone, is 110 000 reads at 1000 files.

**Counts.**

SD: FAT32, 512-byte sectors, 32 KB clusters (a common SDHC format); values of 1 KB.

| Entries | Mount: sectors read | `dir_bytes` | `FolderStore::scan` | Get | Get, missing | Put, new key | Put, replace | Host CPU, mount |
|---|---|---|---|---|---|---|---|---|
| 1000 | 329 615 | 109 609 | 220 006 | 220 | 218 | 1297 | 1338 | 0.2 s |
| 4000 | 5 202 852 | 1 733 237 | 3 469 615 | 870 | 865 | 4813 | 5306 | 2.9 s |

The flash tier: FAT12 over wear levelling, 4 KB sectors and clusters, 4 MiB, values of 1 KB.

| Entries | Mount: sectors read | Get | Put: reads | Put: sector writes (each an erase) |
|---|---|---|---|---|
| 512 (the cap) | 15 626 | 30 | 180–186 | 6–8 |

**A put does five or six searches of the whole directory:**
- create looks for the name;
- FatFS makes the short name with numbered tails, one search per try;
- it finds free entries;
- rename looks up both names.

**A get does two half searches,** because `touch` opens the file a second time. On ESP-IDF that open buys nothing: std's `set_modified` is unsupported there (a cheap fix on its own).

**Time, estimated.** The per-sector time is an assumption until a board measures it:
- SD single-block read (command, the card's access time, the driver): 0.1–0.5 ms;
- a 4 KB read through wear levelling from QIO flash at about 40 MB/s: 0.1–0.2 ms.

| | SD, 1000 files | SD, 4000 files (above today's cap) | Flash, 512 files |
|---|---|---|---|
| Mount | 33–165 s | 9–43 min | 1.6–3.1 s |
| Get | 22–110 ms | 87–435 ms | 3–6 ms |
| Put | 0.13–0.65 s | 0.5–2.6 s | 18–37 ms reading, plus 6–8 erases |

- The device's CPU adds to this: the name comparisons took 0.2 s at 1000 files and 2.9 s at 4000 on the host, and the P4 and S3 are slower. Not measured.
- 4000 files cannot occur under today's caps (1024 on SD, 512 on flash). It is the cost of lifting them, and it shows the growth: four times the files, sixteen times the reads.
- **To settle on a P4 with a card:** time `FolderStore::new` over 1000 files, and 100 gets. Those two numbers give the per-sector time.

**A pack on the same FAT** (`fatsim`):

| | SD, 32 KB clusters | SD, 4 KB clusters | Flash, 4 KB |
|---|---|---|---|
| Get 3 KB at a random offset, 256 MB file | 40 sector reads (walks the cluster chain) | 270 | |
| Get 3 KB at a random offset, 16 MB segment | 8 | 13 | 1.8 (2 MB file) |
| The same with fast seek (read-only handle, link map) | 7 | 7 | |
| Append 3 KB + `f_sync` | 8.2 sector writes | 9.5 | 3.5 (each an erase) |
| Read an index of 1000 entries × 24 B | 48 sector reads in one call | | 1 |

## 3. Design: a pack tier

`PackStore` implements `BlobStore` as `FolderStore` does (`get`, `lookup`, `put_parts`, `remove`, `pin`, `lookup_pin`). `TieredStore`, the classes, the stamps and the tiers' order do not change. On the boards it replaces `FolderStore` in each tier (SD, flash); on the desktop it is the one tier.

### Format: a segmented append log (ADR 0028)

**Logs.** A store is a folder `pack` inside the tier's folder (`eb/pack` on the boards). `FolderStore::scan` skips subfolders: it neither deletes nor evicts them. An older build on the same card therefore leaves the pack alone. The folder holds three logs, and two checkpoint files `index.a` and `index.b`:

| Log | Classes | Written |
|---|---|---|
| `v` | Cache | buffered |
| `c` | Code | buffered |
| `d` | Data, System | synced before `put` returns (see Durability) |

- Code has its own log because it is pinned for a page's life. Cache churn must not leave dead bytes in segments that a pin keeps from compaction.

**Segments.**
- Each log is a run of segment files (`v.000017`, …) of at most 16 MB on SD and the desktop, 256 KB on flash.
- Only the newest segment of a log is written. The others are sealed and never change.
- A value larger than a quarter of a segment gets a segment file of its own, holding that one record: HA's compiled scripts reach hundreds of KB, above a flash segment. Such a segment is deleted whole when its value is replaced or removed, and is never compacted.

**Record:** a 24-byte header, then the key, then the value as the layer gives it (its 12-byte stamp header included, so `TieredStore` is unchanged). Records are not padded.

| Field | Bytes | |
|---|---|---|
| magic | 2 | `EP` |
| kind | 1 | value or tombstone |
| class | 1 | |
| key length | 1 | ≤ 64 |
| reserved | 3 | 0 |
| value length | 4 | |
| sequence | 8 | per store, rising |
| CRC-32 | 4 | of header (CRC field zeroed), key and value |

**Why a log, not slots.**
- Values range from 100 bytes to megabytes, so slots need size classes and fragment.
- Rewriting a slot in place costs a flash erase per write. A log writes each sector once, front to back, which suits both the wear-levelled flash and an SD card's FTL.

**Why segments, not one file.**
- **Compaction headroom.** Compacting one file means copying its live data into a new file: up to the whole store twice. The flash FAT is 3.9 MiB with a 7/8 cap, so that cannot fit. A segment needs one free segment: 256 KB, 7 % of the volume.
- **Seeks.** A random get in a 256 MB file walks the cluster chain (40 reads at 32 KB clusters, 270 at 4 KB). In a 16 MB segment it is 8 or 13, and 7 with fast seek.
- **Fast seek.** ESP-IDF's VFS turns fast seek on only for read-only opens. A sealed segment can be opened read-only.
- **The desktop's scanner** pays per file: 24–270 ms per 16 MB segment, against 8–66 ms per entry today.
- **Few files.** About 16 segments on a 256 MB card store, against 1024 files today, so directory searches stop mattering.

### Index in RAM

- **Per entry:** 8-byte key hash, 2-byte segment, 4-byte offset, 4 bytes of size and class (30 + 2 bits, as `FolderStore`'s `Meta`), 4-byte last use. That is 22 bytes, 24 with alignment, against `FolderStore`'s 16.
- **Table:** a sorted `Vec` with binary search, allocated once at open for `max_entries`:
  - 4096 entries on SD: 96 KB;
  - 1024 on flash: 24 KB.
  - A std `HashMap` would round its buckets up to a power of two: 8192 × 25 B = 205 KB at 4096 entries. An insert moves at most 96 KB, a few tens of µs.
- **Budget:** the store's RAM is not a row in the P4's page-budget table (`boards/shared-real/p4_budget.rs`, `PAGE_HEAP` a constant 26 MB). Today's 70 KB comes out of its 1.17 MB margin, and the pack's 120 KB would too. Add it as a row when the tier is built.
- **Count:** 4096 entries on SD is 2048 HTTP responses, since Cache keys come in pairs. Raising it becomes a RAM decision, no longer a directory-search one.
- **Collisions:** the record holds the full key and a get compares it, so a collision is a miss, never a wrong value.
- **Hash:** FNV-1a 64, as `cache.rs` uses. The index is persisted, and `DefaultHasher` is not guaranteed stable across toolchains.

### Threads

- Each `PackStore` owns one thread that does all its file work: appends, syncs, checkpoints, compaction and reads. The caller (the page thread, or the SD tier's caller on the boards) talks to it through a channel, as `ThreadStore` does.
- **Reads overtake queued writes:** the thread serves reads first. Only Cache puts are queued without waiting: a pending map on the caller's side (keys to values not yet written, plus pending removes) answers gets of them. The map is bounded to 8 MB on the desktop and 512 KB on the boards. Code, Data and System puts wait for their append, so a pin of compiled code always reads the medium, never a RAM copy held for the page's life. Write order within a key is the channel's.
- **Open files:** three log heads, one read handle shared by gets, pins and compaction (reopened as needed, as `FolderStore`'s two are), and a checkpoint while it is written: 5 at most. The flash mount allows 4 (`cfg.max_files`) and the SD mount 5, so the flash mount goes to 6. Each FatFS file carries one sector buffer: 4 KB on flash, 512 B on SD.
- On the boards the flash tier's thread already exists (`ThreadStore`). The SD tier gains one; it has none today. The SD can be driven from any task, so its stack may be in PSRAM.

### Operations

- **get / pin:** look up the hash, then read the header, key and value at the offset. A pin holds its segment: an open handle (at most 2 open, as today) and a pin count that keeps the segment from compaction.
- **put:** append to the head of the class's log and update the index. A full head is sealed and the next segment begun. A replaced value's old record becomes dead bytes.
- **remove:** append a tombstone, then drop the key from the index. Without tombstones, a removed value would come back after a restart.
- **Eviction:** the order is unchanged (lowest class, least recently used, never above the put's class).
  - In `v` and `c`, eviction drops the index entry and counts its bytes dead, with no tombstone. A crash can bring an evicted value back, which is harmless: it was the key's latest value.
  - In `d`, eviction writes a tombstone.
- **Cap:** live and dead bytes both count, since the disk holds both. Compaction, not eviction alone, makes room.
- **Pinned keys:** a replace or remove of a pinned key gives `Full`, as `FolderStore` does today.

### Durability

**Today.** `FolderStore` never syncs (`File::flush` does nothing on a `File`):
- on the desktop, a `localStorage` value survives a process crash but not an OS crash or power loss;
- on the boards, closing the file is FatFS's `f_close`, which syncs.

**Proposed:**

| | `v`, `c` (Cache, Code) | `d` (Data, System) |
|---|---|---|
| Write | buffered; synced every 1 MB or 5 s, and at seal | appended and synced (`f_sync`, `sync_data`) before `put` returns `Stored` |
| Power loss | loses the unsynced tail | loses nothing that returned `Stored` |
| A bad record at open | the log's tail is cut there | the scan stops there; earlier records stay |

- **This is the brief's rule and today's behaviour on the boards**, where every put ends in `f_close`. A synced append is 3.5 sector writes on flash and 8.2 on SD (`fatsim`), against 6–8 and 9–12 for a `FolderStore` put.
- **System puts always sync first.** `TieredStore::stamp` hands out stamps right after putting the mark. If the mark were lost while later entries survived, a boot would reissue stamps, and a stale copy could win across tiers.
- **Owner decision, desktop:** a synced append costs 68–132 ms there (measured). The page thread waits for that on every changed `localStorage.setItem`. The other choice is a group commit within 1 s on the store's thread: a power cut, not a crash, would then lose up to a second of Data. That is still better than today, where the desktop never syncs at all.
- **Flash wear.**
  - About 1000 sectors × 100 000 cycles is 10⁸ erases; five years is then 0.6 erases a second on average, or about 2.5 KB/s of synced writes.
  - `localStorage` rewrites its whole area (up to 64 KB) on every changed `setItem`. One area rewritten every second is 16 erases a second: the partition would wear out in about 70 days, today as with the pack.
  - A byte-rate budget on the flash tier bounds it: Data puts beyond about 2.5 KB/s averaged over a minute (burst 256 KB) are held, the latest value per key, and written when the budget allows. A held put returns `Stored` without being durable yet. This is the one exception to the rule above, and it applies to the flash tier only.
- **Corruption:** a damaged `v` or `c` log is dropped and rebuilt as a cache. A damaged `d` log keeps every record before the first bad CRC.
- **FAT has no journal.** A power cut inside a sync can still damage the FAT or a directory entry, as it can in `FolderStore`'s rename today. The pack makes that window shorter (one append and its directory entry, against create, write and rename), not zero.

### Checkpoints and crash recovery

- **The checkpoint** is the index, written to `index.a` and `index.b` in turn: a header (sequence; each log's head segment and its synced length; entry count; CRC), then the entries sorted by hash. At 4096 entries it is 98 KB.
- **Written** only after syncing the logs it covers (pins read ranges with no CRC check, so it must never point at unsynced bytes). That happens every 256 puts or 4 MB appended, at seal and after compaction, and at exit on the desktop.
- **Two files, not one plus a rename:** FAT's rename does not replace, and a torn write of one file leaves the other.
- **Open:**
  1. Read both checkpoints and take the newest whose CRC holds.
  2. Replay each log from its checkpointed position, checking each record's CRC.
  3. Stop at the first bad or partial record. In `v` and `c`, truncate there; in `d`, keep the file (the next append goes there).
  - A segment newer than the checkpoint is replayed whole.
  - **Cost:** the checkpoint (48 sector reads on SD) plus the tail since it, at most 4 MB.
- **Without a valid checkpoint,** open reads each record's header, one seek per record: about 4096 sector reads on SD, against 330 000 today.
- **Duplicates:** compaction copies a record before deleting its old segment, so a crash in between leaves both. The higher sequence number wins.

### Compaction

- **When:** a sealed segment is half dead, or a put needs room after eviction. It runs on the store's thread, one segment at a time, and begins early once the store passes 90 % of its cap.
- **Which segment:** the one with the most dead bytes, skipping pinned segments.
- **How:**
  1. Copy its live records to its log's head, keeping their sequence numbers.
  2. Sync.
  3. Write a checkpoint.
  4. Delete the segment.
- **Tombstones:** a tombstone is dropped when the segment being compacted is its log's oldest. Then no older record of its key remains anywhere.
- **Write amplification:** at most 2× (a segment is compacted at ≥ 50 % dead). A put that has to wait for room waits for one segment's copy at most: 128 KB on flash, 8 MB on SD.
- **SD wear:** the card's FTL levels wear. Appends in whole sectors are its best case, against 9–12 sector writes per `FolderStore` put (`fatsim`).

### Concurrent processes (desktop)

- **One process per store folder,** as today: the first process takes the exclusive lock on `lock`, and a second runs without a disk store, with a warning. With a pack this is required: the RAM index is the only map of the segments, and two writers would interleave appends.
- **A crash** releases the lock (the OS closes the handle). The next open recovers from the checkpoint and the tail.
- **Several windows** are the app's matter: one process with several windows, or a second launch that hands its URL to the first, as browsers do. A second process could read sealed segments, but it would see a stale index: not proposed.

### Migration from `FolderStore`

- `TieredStore` already migrates lazily over tiers `[pack, folder]`:
  - a get finds an old entry in the folder;
  - a put goes to the pack and removes the key from the folder;
  - the newest stamp wins if both hold a key.

  But that keeps the folder's mount scan on every boot.
- So the pack migrates once, at its first open over an old folder:
  1. Move the Data and System entries, `tier.seq` included, so stamps keep rising.
  2. Delete the other files on the store's thread, a few per call, since on SD each delete is a directory search.
  3. Write a `migrated` marker in `pack`.
- Cache and Code entries are not moved; they are rebuilt on use.
- **A power cut mid-migration** leaves some Data in both places and no marker, so the next open runs the step again.
  - A folder entry is copied only if the pack has no value for the key, or an older stamp: `TieredStore`'s 12-byte header carries one in both.
  - A folder file is deleted only after the `d` log holding its copy is synced.
  - So a rerun never overwrites a newer pack value with the folder's older one.

## 4. Cheaper steps

### A. Write-behind for the Cache class

- **Shape:** `PackStore`'s thread model applied to the `FolderStore` tier today: a wrapper like `ThreadStore` whose Cache puts return before the write. The `FolderStore` is built on the worker, so its open scan runs there too. That takes the first start's 8–20 s at 1000 files (163 s at 5000) off the page thread. Until the scan ends, gets answer `Missing` instead of waiting.
- **Reads overtake queued writes.** The wrapper's pending map (key to `Arc<[u8]>`, plus pending removes) answers `get` and `pin` of queued keys on the caller's side. The worker serves reads before queued writes, so a page's cache lookups never wait behind its own cache fills.
- **What a put returns before its write:**
  - `Stored` if it fits the pending bound (8 MB on the desktop);
  - `Full` if it does not. The HTTP cache then does not keep it, and `TieredStore` tries no other tier.
- **A write that later fails** is dropped. The next put returns `Failed`, so the layer marks the tier down as before. Eviction for a full store runs on the worker.
- **Code, Data and System stay synchronous** until the pack: compiled code is pinned right after its put.
- **Gain:** 7.5–12 ms per Cache put off the page thread. A page with 60 cached responses has 120 puts (head and body), about 1 s.
- **On the boards:** the SD tier would hide 0.13–0.65 s per put (estimated) but hold copies in PSRAM. Worth it only after a board measures the SD, with a small bound (512 KB).

### B. A persisted index for `FolderStore` (stopgap only)

- **What:** a file `~index` holds the hash, use, size and class per file, written from a store thread. At open, list the folder's names only and reconcile:
  - names in both are trusted;
  - unknown names are opened as today;
  - index entries with no file are dropped.
- **Desktop:** the start no longer opens every file, but each entry's first read pays the scanner instead, 26–66 ms, on the page thread. That spreads the 8–20 s over the session's gets rather than removing it.
- **SD:**
  - the mount goes from 330 000 reads to one directory pass plus the index, about 250 reads;
  - after a power cut, up to 255 files written since the last index are unknown and opened one by one: about 56 000 reads at 1000 files;
  - gets and puts keep their 220 and 1300 reads.
- **Verdict:** worth it only if the pack tier is far off. Otherwise it is spent work, since the pack carries the same checkpoint.

### C. Hash subfolders (boards, if the pack tier is not built)

- 64 subfolders by key hash divide each directory search by 64: about 10 sector reads a get and 40 a put at 1000 files.
- It is a layout change, so Data migrates as in section 3.

## 5. Recommendation

1. **Write-behind for the Cache class, on the desktop:**
   - About 1 s per cache-heavy page load comes off the page thread (120 puts × 7.5–12 ms), and the start's open scan moves to the worker (8–163 s measured). The first read of each entry still pays 26–66 ms until the pack lands.
   - The change is small and local. Build it with reads overtaking writes, or it slows every cache lookup instead.
2. **Measure the SD on a P4 with a card:** mount and 100 gets at 1000 files, and whether the index survives a reboot on the SD tier (the `lstat` question is answered for the flash tier in QEMU). It is two numbers and the `entries at mount` log line, no code.
3. **The pack tier (ADR 0028).**
   - The desktop's numbers justify it on their own:
     - the scanner's cost per file falls from 8–66 ms per entry to 24–270 ms per 16 MB segment;
     - a put falls to an append (0.04 ms);
     - the start falls to a checkpoint plus a tail.
   - If the board confirms the estimates, the same tier takes an SD get from 220 sector reads to about 8 and a put from 1300 reads to about 8 writes.
   - If the board shows the SD is cheap (a cache this model does not see), the boards can keep `FolderStore` and the pack is the desktop's tier.
4. The persisted index (B) and subfolders (C) only if the pack tier is postponed.

## Reproducing

`tools/store-measure` (not a workspace member, no CI):
- `win`: a crate that includes `blob.rs`, `folder_store.rs` and `tiered_store.rs` by path. Its modes are in `main.rs`:
  - `patterns 1`, `2` and `3` give the first table (plain patterns and the layer; lead bytes and classes; the steps and the two-write cases);
  - `moved` and `mount` give the open tables;
  - `followup` gives the first reads and the pack;
  - PR #155's `store_bench` is copied in unchanged but for its imports (`pr155`).
- `fatsim`: `build.sh` fetches ESP-IDF v5.5.5's `components/fatfs/src` and builds `sim.c` over a counting RAM disk (in a Linux container: `gcc -O2`). The settings are in `sdkconfig.h`.
