# 0010. Storage is a cache, not swap

Status: Accepted
Date: 2026-11-29

## Context
The owner asked whether an SD card (or flash) could extend RAM. The memory that limits page size is the live document: DOM, computed styles, layout boxes and Parley text layouts (docs/m1/heap.md). These are pointer-dense structures the engine walks on every restyle, layout, hit test and paint. ESP-IDF has no MMU-backed swap for PSRAM, and an SD card is orders of magnitude slower than PSRAM even if it had.

## Decision
No swap. External storage is an application-level cache behind the planned `BlobStore` trait (ADR 0003, a defaulted type parameter `S = NoStore`): key to bytes, a size cap and eviction. Uses, in order: HTTP cache and cookies; images kept compressed and decoded at display size into a bounded RAM cache; history (re-parse a stored body on back instead of re-fetching; today history holds URLs only); cached JS bytecode (J1). SD is preferred over flash for churn (wear). Fonts and ICU data stay mapped from a flash partition, not on the heap.

## Consequences
- Storage does not raise the page-size ceiling. Pages over the engine heap budget are handled by the engine (node limit; cutting a page short is being designed).
- The strip cache is the only large block of plain bytes; spilling off-screen strips to SD may help the 8 MB S3 boards, to be measured with real card timings at gate H2.
- `BlobStore` gets a host implementation (a folder) in the simulator first, then an SD/flash FS one on the ESP.

## Amendment 2026-12-04 (ADR 0024)
`BlobStore::put` and `put_parts` take a `Class` (`Cache`, `Code`, `Data`: what a full store evicts first) and return a `Put` (`Stored`, `Full`, `Failed`) instead of nothing, so a layered store can fall through from a failing tier. A refused put is still not an error for the caller: the value is simply not kept. The decision stands; the store is now one `TieredStore` over the SD card and a flash partition.
