# 0023. Code constants from flash: measure first, map only if it pays

Status: Proposed
Date: 2026-12-04

## Context
- **Owner decision (2026-12-03):** build "code constants mapped from flash" toward Home Assistant under a safe ~24 MB on the P4. The method's census bound was 4.17 MB (ha-fit.md, bound 7) against a 3 MB kill number.
- **That bound counts what cannot be mapped.** It is `js_func_size` (2.23 MB) plus `atom_size` (1.94 MB) at rest.
  - Most of it is the `JSFunctionBytecode` of about 18 900 functions (104 B each on 32-bit since compact arenas, 1.87 MB). QuickJS writes that GC object (refcount, mark, list link, `called` bits, body pointers).
  - Resident bytecode is 0.28 MB and line tables 0.05 MB, since lazy bodies are evicted.
  - The reader rewrites atom operands in the bytecode to runtime atom ids, and atoms carry refcounts and hash links.
- **Derived shares** (docs/js/flash-code.md; struct sizes from the fork compiled with GCC -m32; the HA tapes were not available to measure):
  - lean headers in RAM (A): 0.6 to 0.9 MB;
  - bodies and descriptors read in place from a mapped partition (B): 1.7 to 1.9 MB;
  - B plus ROM code atoms (C): 2.2 to 3.5 MB, the top only with every code atom and constant string in ROM.
  
  A and B are under 3 MB, C reaches it only at its top end, and none closes the gap to 24 MB (3.4 MB at 125 entities, 4.6 MB at 500).
- **Device constraints:**
  - no demand paging (an MMU miss panics);
  - only flash maps, and FAT over wear levelling cannot be mapped;
  - the P4's flash MMU is its own (1 024 × 64 KB); the S3's is shared (512 entries);
  - HA's 7.3 MB store entry does not fit the ≤ 3.9 MB raw partition a 16 MB board leaves with a 12 MiB app slot.

- **Chunk 0 result (2026-12-04, measured, PR for the code census):** composed row, native Intl, compact arenas, at the peak, 125 / 500 entities: A 0.59 to 0.79 MB, **B 1.92 / 1.96 MB**, C 3.12 to 4.04 / 3.16 to 4.09 MB; at rest B 1.81 / 1.83 MB. Constant strings in constant pools are 0.76 MB. By the rule below B is not built (the owner decides), and C is built on B. The firmware also has no compiled-code store today: its page is 6.4 to 7.0 MB higher than the composed row (docs/js/ha-fit.md).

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
- **Otherwise B and C are not built.** Lean headers (A) are offered to the owner on their own merit, 0.6 to 0.9 MB, RAM only.

## Consequences
- **Building waits** for 2 to 3 days of census work, plus re-recording the HA tapes (or the owner's copy).
- **If B goes ahead:**
  - the P4 app slot shrinks from 14 MB to 12 MiB (= the budget);
  - the fork carries an interpreter change (one more load per atom operand) and a header split;
  - code is read through the flash cache it shares with the firmware.
  - Kill before merge: P4 event phases more than 5 % slower, or less than 80 % of the measured share on ha-fit.
- **The 24 MB goal needs other levers.** Run-time strings, the arenas' free slots and component trees are open for a census-first look.
