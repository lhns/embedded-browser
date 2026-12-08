# 0028. Pack store: a segmented append log behind the same `BlobStore`

Status: Proposed
Date: 2026-12-08

## Context
ADR 0024's tiers are `FolderStore`s, one file per entry. Measured and counted on 2026-12-08 (docs/plat/pack-store.md):
- **Desktop (Windows, Defender on):**
  - a put through the layer costs 7.5–12 ms;
  - each new file pays 8–66 ms more at its first open or read, so the first start after a session opens 1000 files in 8–20 s and 5000 in 163 s;
  - one pack file pays that cost once per file, not per entry.
- **Boards (FAT on SD):** FatFS finds a name by reading the directory from its start, one sector per read, with nothing cached. ESP-IDF's FatFS, replaying the store's calls at 1000 files, reads 330 000 sectors to mount, 220 per get and 1300 per put. The mount grows with the square of the file count. The time per sector is not measured on a board: at 0.1–0.5 ms, that is 33–165 s to mount.

The on-disk layout is hard to reverse: changing it again means migrating the Data class again.

## Decision
- **A `PackStore` tier implements `BlobStore` unchanged.** `TieredStore`, classes, stamps and pins are as in ADR 0024. It replaces `FolderStore` in a tier; on the desktop it is the one tier.
- **Folder:** a subfolder `pack` of the tier's folder, which `FolderStore`'s scan neither deletes nor evicts.
- **Three logs:**
  - `v` (Cache) and `c` (Code) are buffered, synced every 1 MB or 5 s;
  - `d` (Data, System) is synced by the store's thread within 1 s (group commit), with a queued put of the same key replacing the earlier one.
- **Each log is a run of segment files** (16 MB on SD and desktop, 256 KB on flash). Only the head segment is written; sealed segments never change. A value larger than a quarter of a segment gets a segment of its own.
- **Record:** a 24-byte header (magic `EP`; kind, value or tombstone; class; key length; value length; `u64` sequence; CRC-32 over header, key and value), then the full key, then the value as the layer gives it. `remove` writes a tombstone; eviction writes one only in `d`.
- **Index:**
  - In RAM: 24 bytes per entry (FNV-1a 64 hash, segment, offset, size and class, last use) in a sorted array allocated at open for `max_entries`: 4096 on SD (96 KB), 1024 on flash (24 KB).
  - Persisted as alternating checkpoints `index.a` / `index.b`, each written only after syncing the logs it covers.
  - Open takes the newest valid checkpoint and replays each log's tail by CRC, cutting `v` and `c` at the first bad record.
- **One thread per store** does all its file work. Reads are served before queued writes, and a caller-side map answers gets of queued keys.
- **Compaction** copies a sealed segment's live records to its log's head once half of it is dead, then deletes it. It skips pinned segments. Sequence numbers settle the duplicates a crash leaves. A tombstone is dropped when its segment is its log's oldest.
- **One process per store folder** (the desktop's existing lock).
- **Migration:** at the first open over a `FolderStore` folder, move Data and System (`tier.seq` included), delete the rest in the background, and rebuild Cache and Code on use.

## Consequences
- **Segments rather than one file.**
  - Compacting one file needs up to twice the store, which the 3.9 MiB flash FAT at a 7/8 cap cannot hold.
  - A random get in a 256 MB FAT file reads 40 sectors at 32 KB clusters and 270 at 4 KB, against 8–13 in a 16 MB segment (`fatsim`), or 7 with the fast seek that ESP-IDF allows only on read-only handles.
- **A log rather than slots:** values span 100 B to MBs, and rewriting a slot in place costs a flash erase.
- **Durability is per class:**
  - a power cut loses at most the last second of Data and the unsynced tail of Cache and Code;
  - FAT's own metadata can still tear, as `FolderStore`'s rename can today;
  - on the desktop that is better than today, where Data is never synced.
- **Flash wear is bounded by coalescing** Data puts per key per second. Without it, one 64 KB `localStorage` area rewritten every second would wear out the partition in about 70 days.
- **RAM:** 120 KB at most for both tiers' indexes. Like today's 70 KB, it comes out of the P4 budget's margin, so `p4_budget.rs` should list it.
- **Build order** (pack-store.md, section 5):
  1. write-behind for the Cache class, on the desktop;
  2. a board measurement of the SD;
  3. this tier.

  If the board shows SD lookups are cheap, the boards may keep `FolderStore`.
- **Desktop processes:** a second one still runs without a disk store. Several windows are for the app to share (one process, or a hand-off of the URL), not the files.
