# Pack store: measurements and design

A store tier that keeps its entries in a few large files rather than one file per entry. It sits behind the same `BlobStore` trait as `FolderStore` and is a tier of ADR 0024's `TieredStore`. The format is ADR 0028 (Proposed). This page holds the measurements behind it (2026-12-08), the design, the cheaper steps that come first, and the order to build them in. Nothing here is built yet.

## Short answer

- **Desktop (Windows, Defender on):** the app's put costs 7.5–12 ms, not 28 ms. The 28 ms came from the benchmark's data, not from `FolderStore`. Defender's cost moves rather than goes away: a file written in the app's pattern pays 13–20 ms more on its first open, so the next start opens 1000 such files in 13–20 s and 5000 in 163 s. A start whose files were already opened once takes 0.2 ms a file.
- **Boards (FAT on SD):** every lookup reads the whole directory one 512-byte sector at a time. This is FatFS's linear name search, and nothing caches it. These are counts from ESP-IDF's own FatFS, not timings from a board. At 1000 files:
  - mounting reads 330 000 sectors;
  - a get reads 220;
  - a put reads 1300.
  At 0.1–0.5 ms a sector (assumed), that is 33–165 s to mount, 22–110 ms a get and 0.13–0.65 s a put. Four times the files costs sixteen times the reads at mount.
- **Build first:**
  1. A persisted index for `FolderStore`, with names-only reconciling at open. It removes the per-file open at start on both platforms.
  2. Write-behind for the Cache class on the desktop. It takes 8–10 ms per put off the page thread.
  3. A board measurement of SD sector latency, before the pack tier itself.

  The pack tier is the fix for the SD's per-operation cost, and it is worth building once a board confirms that cost.

## 1. The 28 ms put on Windows

**Method.** `FolderStore`, `TieredStore` and plain `std::fs` patterns were timed on the same NVMe disk in `%LOCALAPPDATA%\Temp`, Defender's real-time protection on. Each run writes 1000 entries sized like PR #155's benchmark (60 % 3 KB, 30 % 24 KB, 10 % 200 KB). The variants run interleaved in rotating order, 10 rounds, so the machine's load drift hits all of them alike. Other containers were running on the machine, so expect up to about 2x between runs; the ranges below come from repeated runs.

| Pattern (1000 new files) | ms per put |
|---|---|
| `fs::write`, new name | 2.5 |
| `fs::write` to a temporary file, then rename to a new name | 7.5–8.4 |
| class byte, then value (two writes), then rename; value starts with `0x00`, class byte `0x00` | **24.6–34.3** |
| the same with class byte `0x01`, `0x02`, `0x03` or `0x45` | 7.9–10.4 |
| the same, but class byte and value joined in one write | 7.1–8.7 |
| two writes, `0x00` then `0x00…`, no rename | 21.8 |
| `0x00`, then `EBT1…` header, then value (the app's file) | 8.2 |
| `FolderStore::put`, Cache class (byte `0x00`), value starting `0x00` (PR #155's benchmark; its own code, rerun twice: 22.3 and 32.6) | 17.5–32.6 |
| `FolderStore::put`, Code or Data class | 11.0–13.7 |
| **`TieredStore` over `FolderStore`** (the app's put) | **7.5–11.8** |
| write to a temporary file, `sync_all`, rename | 47 |

The steps of one put in the slow pattern, against the same pattern with class byte `0x01`:

| Step | lead `0x00`, value `0x00…` | lead `0x01` |
|---|---|---|
| create | 1.1 ms | 1.0 ms |
| first write (1 byte) | 0.2 ms | 0.2 ms |
| second write (the value) | **16.9 ms** | 0.9 ms |
| close | 0.5 ms | 0.3 ms |
| rename | 5.9 ms | 5.3 ms |

**Explanation.** The extra cost sits in the second write, and only when the file then starts with two zero bytes. A one-byte file holding `0x00` is extended by data that starts with `0x00`. The same bytes in one write cost nothing extra. Some content inspection on the write path is the likely cause, most likely Defender's. It cannot be switched off on this machine, so that is not isolated.

PR #155's benchmark writes Cache-class entries (class byte `0x00`) whose test data starts with `0x00`. It also calls `FolderStore` directly, without the layer's header. Its 28 ms is that case. The app always writes through `TieredStore`, so its second write starts with `EBT1`, and its put is the 7.5–11.8 ms row: create 1 ms, writes 1 ms, close 0.3 ms, rename 5 ms. The rename is the largest step.

**The cost moves, it does not vanish.** Files were written in each pattern and the store was then opened three times:

| 1000 files | put | 1st open, per file | 2nd and 3rd open, per file | put + 1st open |
|---|---|---|---|---|
| PR #155's pattern | 17.5–32.6 ms | 7.8–15.4 ms | 0.2–0.3 ms | 25–48 ms |
| app's pattern (`TieredStore`) | 7.7–11.8 ms | 12.9–19.5 ms | 0.2 ms | 21–31 ms |

At 5000 files in the app's pattern, the first open took **163 s** (33 ms a file) and a get 3.7 ms. So the start after a session that wrote many entries pays Defender's scan of each new file. PR #155's own benchmark, rerun here twice unchanged, opened its 1000 files in 8.1 and 15.4 s, not 0.43 s, and its control "two writes, then rename" took 8.1–9.3 ms, not 28 ms: the 0.43 s and 1.5 s look like a store already scanned (an earlier run over the same names, or Defender's cache). Its 4096-file cap was set on those figures. In the app's pattern, a cap of 4096 files means a start of up to about 1–2 minutes after a session that filled it.

**No fix in `FolderStore`'s write path.** No cheap local change removes the per-file cost. Joining the class byte and header into one write saves nothing in the app's pattern, which is already 8 ms. Dropping the rename would leave a torn value under the real name after a crash. The per-file cost is the file system's and the scanner's, not the store's. That is why no fix PR was opened.

Two things belong in PR #155's branch and are reported rather than edited here:
- `store_bench.rs` should put through `TieredStore`, or at least use data that does not start with `0x00`.
- `docs/desktop.md`'s put and open figures should be corrected as above.

**Linux:** not measured here; no on-access scanner is expected.

## 2. Mount time on the boards' FAT

**Why not QEMU.**
- The QEMU boards have no SD card. QEMU is run with flash only (`-drive if=mtd`), and the S3/P4 QEMU machines emulate no SD host.
- The flash tier's FAT (3.9 MiB, 4 KB clusters, cap 7/8) cannot hold 1000 files, and its cap is 512 entries (`FLASH_MAX_ENTRIES`).
- QEMU's time is the host's, not the medium's.

What decides mount time is how many sectors FatFS reads, one call each, and how long one read takes on the card. The first is exact on the host; the second needs a board.

**Method (`fatsim`).**
- ESP-IDF v5.5.5's FatFS (`components/fatfs/src`, unchanged) is compiled on the host with the boards' settings: long names on the heap, `FF_MAX_LFN` 64, per-file cache, no fast seek. It runs over a RAM disk that counts `disk_read` and `disk_write` calls. Re-entrancy is off; it only adds locks.
- The harness replays the calls the store makes, through Rust std and ESP-IDF's VFS:
  - **Mount:**
    - `store_plan`'s `dir_bytes` (readdir, stat each);
    - `FolderStore::scan` (per file: readdir, stat, open, read 1 byte, close);
    - `TieredStore::new`'s read of `tier.seq`.
  - **Get:** open, read, close, then `touch` (open for write, close).
  - **Put:** create `~key`, write class byte, header and value, close, rename; on "exists", unlink and rename again.
- Keys are as the browser makes them: HTTP cache `<16 hex>.h`/`.b` (18 characters, 3 directory entries each) and `jsbc.<32 hex>` (37 characters, 4 entries), one `jsbc` per five keys.

**What a mount does per file**, read from source, not run on a board:
- Rust std on `espidf` reads directories with `readdir_r` and gets `DirEntry::metadata` by path (`lstat`). ESP-IDF's VFS caches the entry's `FILINFO` only in `readdir`, not in `readdir_r`. So the stat misses that cache and is a `f_stat`: a linear search of the directory from its start. The source read is upstream std master; the pinned nightly (2026-10-19) is assumed to match.
- `File::open` is another `f_open`, another linear search, then a 1-sector read of the file's first cluster.
- FatFS keeps one sector window per volume, and ESP-IDF's SD driver has no block cache. Every search therefore reads the directory again from the card, one 512-byte sector per call.
- On SD, `dir_bytes` adds a third search per file.
- Not settled: whether `lstat` links to `stat` on ESP-IDF. ESP-IDF's VFS has no `lstat`. If it fails, the scan skips every file: cheap, but the index then starts empty and evicts nothing it found. Either way it needs a board check.

**Counts.**

SD: FAT32, 512-byte sectors, 32 KB clusters (a typical SDHC format).

| Entries | Mount: sectors read | of which `FolderStore::scan` | Get | Get, missing key | Put, new key | Put, replace | Host CPU, mount |
|---|---|---|---|---|---|---|---|
| 1000 | 329 615 | 220 006 | 220 | 218 | 1297 | 1338 | 0.2 s |
| 4000 | 5 202 852 | 3 469 615 | 870 | 865 | 4813 | 5306 | 2.9 s |

Flash tier: FAT12 over wear levelling, 4 KB sectors and clusters, 4 MiB.

| Entries | Mount: sectors read | Get | Put: reads | Put: sector writes (each one an erase) |
|---|---|---|---|---|
| 512 (the cap) | 15 626 | 30 | 180–186 | 6–8 |

A put does five or six whole-directory searches:
- create looks for the name;
- FatFS makes the short name with numbered tails, one search per try;
- it finds free entries;
- rename looks up both names.

A get does two half searches, because `touch` opens the file again. On ESP-IDF that second open buys nothing: `set_modified` is unsupported there.

**Time, estimated.** The per-sector latency is an assumption until a board measures it:
- SD single-block read (CMD17 plus the card's access time plus the driver): 0.1–0.5 ms;
- a 4 KB read through wear levelling from QIO flash at about 40 MB/s: 0.1–0.2 ms.

| | SD, 1000 files | SD, 4000 files (above today's cap) | Flash, 512 files |
|---|---|---|---|
| Mount | 33–165 s | 9–43 min | 1.6–3.1 s |
| Get | 22–110 ms | 87–435 ms | 3–6 ms |
| Put | 0.13–0.65 s | 0.5–2.6 s | 18–37 ms reading, plus 6–8 erases |

- The device's CPU adds to this: FatFS's name comparisons took 0.2 s at 1000 files and 2.9 s at 4000 on the host. The P4 and S3 are several times slower; not measured.
- 4000 files cannot occur under today's caps (1024 on SD, 512 on flash). It is the cost of lifting them, and it shows the growth: four times the files is sixteen times the reads.
- **To confirm on a P4 with a card:** time `FolderStore::new` over 1000 files and 100 gets; check that the `eb: store:` line follows within the estimate. Two numbers settle the per-sector latency.

**The pack on the same FAT** (`fatsim`, one file kept open):

| | SD, 32 KB clusters | Flash, 4 KB |
|---|---|---|
| Get 3 KB at a random offset in a 256 MB file | 40 sector reads (walks the cluster chain); 270 at 4 KB clusters | 1.8 (2 MB file) |
| The same in a 16 MB segment | 8 (32 KB clusters), 13 (4 KB) | |
| The same with fast seek (read-only handle, link map) | 7, any size | |
| Append 3 KB + `f_sync` | 8.2 sector writes | 3.5 |
| Open: read an index of 1000 entries × 24 B | 48 sector reads (one call) | 1 |

## 3. Design: a pack tier

`PackStore` implements `BlobStore` (`get`, `lookup`, `put_parts`, `remove`, `pin`, `lookup_pin`), as `FolderStore` does. `TieredStore`, the classes, the stamps and the tiers' order do not change. On the boards it replaces `FolderStore` in each tier (SD, flash); on the desktop it is the one tier.

### Format: segmented append log (ADR 0028)

**Logs and segments.**
- A store is a folder with two logs: `v` (volatile: Cache and Code) and `d` (durable: Data and System).
- Each log is a run of **segment files** (`v.000017`, …) of at most `segment` bytes: 16 MB on SD and desktop, 256 KB on flash.
- Only the newest segment of each log is written. The others are sealed and never change.
- The folder also holds two checkpoint files, `index.a` and `index.b`.

**Record.** Each record is a header (24 bytes), then the key, then the value:

| Field | Bytes | |
|---|---|---|
| magic | 2 | `EP` |
| kind | 1 | value or tombstone |
| class | 1 | |
| key length | 1 | ≤ 64 |
| reserved | 3 | |
| value length | 4 | |
| sequence | 8 | per store, rising |
| CRC-32 | 4 | of header (CRC field zeroed), key and value |

- The value is what the layer gives (its 12-byte stamp header included), so `TieredStore` is unchanged.
- Records are not padded: alignment buys nothing on FAT, where the file's own buffer absorbs partial sectors.

**Why a log, not slots.**
- Values range from 100 bytes to megabytes, so slots need size classes and fragment.
- Rewriting a slot in place is a flash erase per write. A log writes each sector once, front to back, which is what both the wear-levelled flash and the card's FTL do best.

**Why segments, not one file.**
- **Compaction headroom.** Compacting a single file means copying the live data into a new file, up to the whole store twice. The flash tier's FAT is 3.9 MiB with the cap at 7/8 (3.4 MB), so that copy cannot fit; a segment needs one segment free (256 KB, 7 % of the volume).
- **Seeks.** A seek in a large FAT file walks its cluster chain: 40 sector reads per get in a 256 MB file at 32 KB clusters, 270 at 4 KB clusters. In a 16 MB segment it is 8 and 13, and 7 with fast seek.
- **Fast seek.** ESP-IDF enables fast seek only for read-only opens, and a sealed segment can be opened read-only.
- **Few files.** About 16 segments on a 256 MB card store and 13 on flash, against 1024 and 512 files today. Directory searches stop mattering.

### Index in RAM

- Per entry: 8-byte key hash, 2-byte segment, 4-byte offset, 4 bytes of size and class (30 + 2 bits, as `FolderStore`'s `Meta`), 4-byte last use. That is 22 bytes, 24 with alignment, against `FolderStore`'s 16.
- The record holds the full key. A get compares it, so a hash collision is a miss, never a wrong value.
- The table is allocated once, at open, for `max_entries`. The P4's page budget (26 MB from the PSRAM left, #156) is then computed after it, and the index never grows into a page.
  - At 4096 entries on SD: 24 B × 4096 / 0.875 load = **112 KB**.
  - At 1024 entries on flash: 28 KB.
  - Both are 0.5 % of the 26 MB budget, against 70 KB for both tiers today. The count, not the bytes, bounds it, as today.
- An entry count of 4096 on SD is 2048 HTTP responses; Cache keys come in pairs. Raising it is a RAM decision, no longer a directory-search one.
- The hash must be stable across toolchains: FNV-1a 64, as `cache.rs` uses. `DefaultHasher` is not guaranteed stable, and the index is persisted.

### Operations

- **get / pin:** look up the hash, then read the header, key and value at the offset. A pin keeps the segment open (at most 2 open, as `FolderStore`) and counts a pin on the segment.
- **put:** append a record to the head of its log and update the index. If the head is full, seal it and start the next segment. Replacing a key only moves the index; the old record becomes dead bytes.
- **remove:** append a tombstone (synced in `d`) and drop the key from the index. Tombstones are needed: without them a removed value would come back after a restart.
- **Eviction (cap):** the order is unchanged (lowest class, least recently used, never above the put's class). Evicting drops the entry from the index and counts its bytes dead; it writes no tombstone. A crash can bring an evicted Cache or Code value back, which is harmless: it was the key's latest value. Durable entries are only evicted by a Data put, and the `d` log's evictions write tombstones.
- **Cap accounting** counts live and dead bytes alike (what the disk holds), so compaction, not eviction alone, makes the room.

### Durability

| | `v` log (Cache, Code) | `d` log (Data, System) |
|---|---|---|
| Write | buffered; `f_sync`/`flush` at most every 1 MB or 5 s, and at seal | `f_sync` (FAT) / `sync_data` (desktop) before `put` returns `Stored` |
| Power loss | loses the unsynced tail | loses nothing that returned `Stored` |
| Corrupt or unreadable | the log is dropped and rebuilt as a cache | the record's CRC ends the scan there; earlier records stay |

- Two logs keep the durable data small and rarely compacted.
- They keep its failure domain apart from the cache's churn: a torn cache segment never takes `localStorage` with it.
- FAT itself has no journal. A power cut inside `f_sync` can still damage the FAT or the directory entry, as it can for `FolderStore`'s rename today. The design makes that window shorter (one append, against create plus rename), not zero.
- On flash, each synced append costs about 3.5 sector writes, each an erase (`fatsim`), against 6–8 for a `FolderStore` put.

### Checkpoints and crash recovery

- **The checkpoint** is the index written to `index.a` or `index.b`, alternating. It holds a header (sequence, each log's head segment and its length at checkpoint time, entry count, CRC) and the entries sorted by hash. At 4096 entries it is 98 KB.
- It is written:
  - by the store's thread (write-behind or `ThreadStore`), never the page thread;
  - every 256 puts or 4 MB appended, at seal and at compaction;
  - on desktop exit.
- Two files rather than one with a rename: FAT's rename does not replace, and a torn write of one file leaves the other.
- **Open:**
  1. Read both checkpoints and take the newest whose CRC holds.
  2. Replay each log from its checkpointed head position to the end, record by record, checking CRCs.
  3. Stop at the first bad or partial record, and truncate the tail there in `v`. In `d`, stop and keep the file as is (a later append overwrites from there).
  - A sealed segment newer than the checkpoint is replayed whole.
  - **Cost:** the checkpoint read (48 sector reads on SD) plus the tail since it, at most 4 MB.
- With no valid checkpoint, open reads every record's header (one seek per record) in segment order. That is about 4096 sector reads on SD, against 330 000 today.
- The sequence number orders duplicates: compaction can copy a record before deleting its old segment, and a crash in between leaves both.

### Compaction

- **When:** dead bytes in a sealed segment pass half of it, or the store needs room for a put after eviction. It runs on the store's thread, a segment at a time.
- **Which segment:** the one with the most dead bytes, skipping segments with pins.
- **How:**
  1. Copy its live records to the head, keeping their sequence numbers.
  2. Sync.
  3. Write a checkpoint.
  4. Delete the segment.
- **Cost:** write amplification is at most 2× (a segment is compacted at ≥ 50 % dead). A put that needs room waits for at most one segment's copy: 256 KB on flash, at most 8 MB on SD; the store compacts ahead when it passes 90 % of its cap.
- **Wear:**
  - Flash: 1000-odd 4 KB sectors × about 100 000 cycles, spread by wear levelling. At 3.5 erases per synced put and 1 erase per 4 KB of buffered cache, HA's 7 MB of code per release (monthly) plus its cache is far below one erase per sector per day.
  - SD: the card's FTL levels wear; sequential appends in whole sectors are its best case, against today's create, write and rename per entry (9–12 sector writes, `fatsim`).
- **Pins:** a pinned record's segment is not compacted until its pins drop. A replace or remove of a pinned key gives `Full`, as `FolderStore` does today.

### Concurrent processes (desktop)

- One process owns a store folder, as today: the first takes the exclusive lock on `lock`, and a second instance runs without a disk store, with a warning. With a pack this is required, not just tidy: the RAM index is the only record of what lives where, and two writers would interleave appends in one segment.
- A crashed process releases the lock (the OS closes the handle). The next open recovers from the checkpoint and tail as above.
- Sharing between windows is the app's business, not the store's: one process with several windows, or a second launch that hands its URL to the first, as browsers do. Read-only opens of sealed segments by a second process would work, but would see a stale index: not proposed.

### Migration from `FolderStore`

- `TieredStore` already migrates lazily. With tiers `[pack, folder]`:
  - a get finds an old entry in the folder;
  - a put goes to the pack and removes the key from the folder;
  - the newest stamp wins if both hold a key.
  Only the folder's mount scan remains.
- The pack store therefore migrates once, at its first open over an old folder:
  1. Move the Data and System entries eagerly. There are few, and `tier.seq` must come along so stamps keep rising.
  2. Delete the folder's other files on the store's thread, a few per call. On SD each delete is a directory search.
  3. Remove the folder when empty.
- Old Cache and Code entries are not moved; they are rebuilt on use. A marker file `migrated` makes the step run once.
- On the boards the folder stays `eb`; the pack's files take names a key cannot have (`~`-prefixed), so both layouts can share the folder during the move.

## 4. Cheaper steps first

### A. Persisted index for `FolderStore`

- The same checkpoint idea, for the folder layout. A file `~index` holds the hash, use, size and class per file (16 bytes each), plus a CRC, written from the store's thread every 256 puts and on desktop exit.
- At open: read it, then list the folder's **names only** (no stat, no open), and reconcile:
  - names in both are trusted;
  - names only on disk are opened as today (the files a crash left);
  - index entries with no file are dropped.
- **Gains:**
  - Desktop: mount stops opening every file. 13–33 ms a file at the first start after a session (163 s at 5000) becomes one directory listing. The file cap could rise from 4096.
  - SD: mount goes from 330 000 sector reads at 1000 files to one directory pass (about 200 reads) plus the index (48).
  - Gets and puts on SD keep their directory searches (220 and 1300 sectors).
- **Small change:** one file format and the open path of `FolderStore`. The trait, the layer and the boards are unchanged.

### B. Write-behind for the Cache class (desktop first)

- A tier wrapper on a worker thread, like `ThreadStore`, whose put returns before the write for `Class::Cache`.
- **Read-your-writes:** the wrapper keeps a map of pending keys to their value (`Arc<[u8]>`) on the caller's side. `get` and `pin` answer from it first; `remove` drops the key from it and queues the remove. The channel's order keeps later writes after earlier ones.
- **What an unanswered put returns:**
  - `Stored`, if the value fits the pending bound (bytes, 8 MB on the desktop);
  - `Full` if it does not. The HTTP cache then just does not keep it, and `TieredStore` does not try another tier.
  - A write that later fails is dropped and recorded. The next put returns `Failed`, so the layer marks the tier down as it would have. A full store's eviction runs on the worker.
- Code, Data and System puts stay synchronous: compiled code is pinned soon after its put, and Data must be durable when `Stored` returns.
- **Gain:** 7.5–12 ms per Cache put off the page thread. A page whose 60 responses go into the cache (120 puts, head and body) loads about 1 s sooner on this machine.
- **On the boards:** the SD tier is called on the engine thread. Write-behind there would hide 0.13–0.65 s per put (estimated) but hold copies in PSRAM. It fits after a board measurement, with a small bound (512 KB).

### C. Hash subfolders (boards, only if the pack tier is not built)

- 64 subfolders by key hash cut each directory search 64-fold: a get reads about 10 sectors and a put about 40 at 1000 files.
- It is a layout change too: Data must migrate as in §3. If the pack tier comes anyway, this step is spent work.

## 5. Recommendation

1. **Build A, the persisted index, first.** It fixes the measured worst case on the desktop: 8–20 s at 1000 files and 163 s at 5000 for the first start after a session. It fixes the estimated worst case on the boards too: 33–165 s at 1000 files on SD. The change is small and local.
2. **Then B, write-behind for the Cache class, on the desktop:** 7.5–12 ms per put off the page thread, about 1 s per cache-heavy page load.
3. **Measure the SD on a P4 board** before the pack tier: mount time and get time at 1000 files settle the per-sector latency. If a get costs tens of milliseconds, as estimated, the pack tier (ADR 0028) is the next store work. It brings an SD get to a few sector reads and an SD put to about 8 sector writes. On the desktop it brings a put to 0.2–0.6 ms (#155's pack figure) and the start to the checkpoint plus a tail.
4. If the board shows SD lookups are cheap (a card or driver cache this model does not see), the pack tier is a desktop matter only. Write-behind plus the persisted index may then be enough there.

## Reproducing

The harnesses are not in the repository: they are measurements, not tests. They can be added under `tools/` if wanted.

- **Windows:** a crate that includes `blob.rs`, `folder_store.rs` and `tiered_store.rs` by path and times the patterns above, plus "put n, then open 3 times".
- **FAT:** ESP-IDF v5.5.5's `components/fatfs/src` with an `sdkconfig.h` that matches the boards (`CONFIG_FATFS_LFN_HEAP`, `MAX_LFN` 64, per-file cache, no fast seek, `WL_SECTOR_SIZE` 4096), `FF_FS_REENTRANT` 0, over a counting RAM disk. Run in a `rust:1-slim-bookworm` container with `gcc -O2`.
