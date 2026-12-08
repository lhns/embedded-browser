# 0028. Pack store: a segmented append log behind the same `BlobStore`

Status: Proposed
Date: 2026-12-08

## Context
ADR 0024's tiers are `FolderStore`s, one file per entry. Measured and counted on 2026-12-08 (docs/plat/pack-store.md):
- **Desktop (Windows, Defender on):** a put through the layer costs 7.5–12 ms. Each new file also pays 8–20 ms on its first open, so the first start after a session opens 1000 files in 13–20 s and 5000 in 163 s.
- **Boards (FAT on SD):** FatFS finds a name by reading the directory one sector at a time, with no cache. ESP-IDF's own FatFS, replaying the store's calls at 1000 files, reads:
  - 330 000 sectors to mount;
  - 220 sectors per get;
  - 1300 sectors per put.

  The reads grow with the square of the file count at mount. The time per sector is not measured on a board; at 0.1–0.5 ms it is 33–165 s to mount and 22–110 ms a get.

The on-disk layout is hard to reverse: a later change means migrating the Data class again.

## Decision
- **A `PackStore` tier implements `BlobStore` unchanged.** `TieredStore`, classes, stamps and pins are as in ADR 0024. On the boards it replaces `FolderStore` in each tier; on the desktop it is the one tier.
- **Two logs per store:**
  - `v` for Cache and Code: buffered, synced at most every 1 MB or 5 s;
  - `d` for Data and System: synced before `put` returns `Stored`.

  A damaged `v` log is dropped as a cache; a damaged `d` log keeps every record before the first bad CRC.
- **Each log is a run of segment files** (16 MB on SD and desktop, 256 KB on flash). Only the head segment is written; sealed segments never change.
- **Record:** 24-byte header (magic `EP`, kind value or tombstone, class, key length, value length, `u64` sequence, CRC-32 over header, key and value), then the full key, then the value as the layer gives it. `remove` writes a tombstone; eviction does not.
- **Index:**
  - In RAM: 24 bytes per entry (stable 64-bit FNV-1a hash, segment, offset, size and class, last use), allocated once at open for `max_entries`: 4096 on SD (112 KB), 1024 on flash (28 KB).
  - Persisted as alternating checkpoints `index.a` / `index.b` (CRC, each log's head position).
  - Open reads the newest valid checkpoint and replays each log's tail from there, truncating `v` at the first bad record.
- **Compaction** copies a sealed segment's live records to the head when half of it is dead, then deletes it. It runs on the store's thread, a segment at a time, skipping pinned segments; sequence numbers settle duplicates a crash leaves. It needs one free segment of headroom.
- **One process per store folder** (the desktop's existing lock).
- **Migration** from `FolderStore`:
  - at first open, move Data and System entries (with `tier.seq`);
  - delete the rest in the background;
  - rebuild Cache and Code on use.

## Consequences
- **Segments rather than one file:**
  - Compacting one file needs up to twice the store, which the 3.9 MiB flash FAT at a 7/8 cap cannot hold.
  - A get at a random offset in a 256 MB FAT file reads 40 sectors at 32 KB clusters and 270 at 4 KB, against 8–13 in a 16 MB segment (`fatsim`).
  - Only read-only handles get ESP-IDF's fast seek, and a sealed segment can open read-only.
- **A log rather than slots:** values span 100 B to MBs, and in-place slot rewrites cost a flash erase each.
- **Durability is per class**, not per store: a power cut loses the unsynced tail of the cache, never a `Stored` Data value short of FAT's own metadata damage, which `FolderStore`'s rename risks too.
- **RAM:** the index is preallocated, so the P4's page budget is computed after it. The count of entries, not their bytes, bounds it, as in ADR 0024.
- **Build after the cheaper steps** (pack-store.md section 5): a persisted index for `FolderStore`, write-behind for the Cache class, and a board measurement of SD sector latency. If the board shows SD lookups are cheap, the pack tier is for the desktop only.
- A second desktop process still runs without a disk store; sharing across windows is for the app (one process, or a hand-off of the URL), not for the files.
