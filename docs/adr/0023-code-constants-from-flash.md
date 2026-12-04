# 0023. Code constants from flash: measure first, map only if it pays

Status: Proposed
Date: 2026-12-04

## Context
- **Owner decision (2026-12-03):** build "code constants mapped from flash" toward Home Assistant under a safe ~24 MB on the P4. The method's census bound was 4.17 MB (ha-fit.md, bound 7) against a 3 MB kill number.
- **That bound counts what cannot be mapped.** It is `js_func_size` (2.23 MB) plus `atom_size` (1.94 MB) at rest.
  - 1.95 MB of it is the 108-byte `JSFunctionBytecode` of about 18 900 functions. QuickJS writes that GC object (refcount, mark, list link, `called` bits, body pointers).
  - Resident bytecode is 0.28 MB and line tables 0.05 MB, since lazy bodies are evicted.
  - The reader rewrites atom operands in the bytecode to runtime atom ids, and atoms carry refcounts and hash links.
- **Derived shares** (docs/js/flash-code.md; struct sizes from the fork compiled for i686; the HA tapes were not available to measure):
  - lean headers in RAM (A): about 0.9 MB;
  - bodies and descriptors read in place from a mapped partition (B): about 1.7 MB;
  - B plus ROM code atoms (C): 2.2 to 2.9 MB.
  
  All are under 3 MB, and none closes the gap to 24 MB (3.4 MB at 125 entities, 4.6 MB at 500).
- **Device constraints:**
  - no demand paging (an MMU miss panics);
  - only flash maps, and FAT over wear levelling cannot be mapped;
  - the P4's flash MMU is its own (1 024 × 64 KB); the S3's is shared (512 entries);
  - HA's 7.3 MB store entry does not fit the ≤ 3.9 MB raw partition a 16 MB board leaves with a 12 MiB app slot.

## Decision
- **Measure before building.** Chunk 0 adds a code census to the fork and to `ha-fit-run`, at the peak and at rest. It reports per category: headers, constant header fields, closure variables, constant-pool slots, resident bytecode, line tables and `vardefs`, atoms split into headers, characters and tables, the atoms the blobs reference, and constant-pool strings. It runs on the composed row at 125 and 500 entities.
- **B is built only if** its measured share at the peak is at least 3 MB **and** the owner provides flash room for HA's entry. B as designed in docs/js/flash-code.md:
  - a raw `ebcode` partition mapped once at boot;
  - the compiled-code store's entries written there on a second miss, with write limits;
  - position-independent bytecode (blob-local atom operands through the blob's atom table);
  - RAM stubs over read-only descriptors;
  - bodies used in place, each 1 KiB chunk MAC-checked at its first use per pin and trusted until the unpin, since the store never writes a pinned entry;
  - a copy fallback per body;
  - the S3 opted out.
- **Otherwise B and C are not built.** Lean headers (A) are offered to the owner on their own merit, about 0.9 MB, RAM only.

## Consequences
- **Building waits** for 2 to 3 days of census work, plus re-recording the HA tapes (or the owner's copy).
- **If B goes ahead:**
  - the P4 app slot shrinks from 14 MB to 12 MiB (= the budget);
  - the fork carries an interpreter change (one more load per atom operand) and a header split;
  - code is read through the flash cache it shares with the firmware.
  - Kill before merge: P4 event phases more than 5 % slower, or less than 80 % of the measured share on ha-fit.
- **The 24 MB goal needs other levers.** Run-time strings, the arenas' free slots and component trees are open for a census-first look.
