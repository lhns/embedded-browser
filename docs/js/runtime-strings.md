# Run-time strings: what they are, and what would shrink them

Date: 2026-12-07. Roadmap node `js-runtime-strings`. The question: Home Assistant's page holds 2.44 MB of strings at rest (22 219 strings, ha-stock-real-host.md, an older shim run counted by `JS_ComputeMemoryUsage`). It is the largest memory item left. What are those strings, and what generic mechanism would shrink them? That figure counted value strings only; ha-stock-real-host.md lists atoms apart, at 1.94 MB. Like for like it is now **1.64 MB of values at rest** (21 254 strings, 125 entities, device-like build), and 0.50 MB of that is code constants. The 2.84 MB below is values and atoms together, not growth. Home Assistant is only the yardstick here; every mechanism below is generic.

## Short answer

- **Every live string, counted.** A measurement-only fork build lists every live `JSString` and rope, records where each was made, and dumps them at the peak, after the load, after the push, at the end and at rest (method below). On the device-like build, at the peak:
  - **125 entities:** 46 314 strings, **2.84 MB**: values 1.64 MB (21 258), string atoms 1.14 MB (22 724), symbols 0.05 MB.
  - **500 entities:** 50 793 strings, **3.19 MB**: values 1.94 MB, atoms 1.20 MB.
  - **At rest** it is nearly the same set: 2.78 and 3.01 MB.
    - At 125 entities, 0.06 MB of the peak's strings are gone at rest: atoms of bodies that were read and then evicted.
    - At 500, 0.18 MB is gone. 0.13 MB of it was made by `Response.json()` while a fetched JSON file was being parsed at the peak; the rest is atoms of evicted bodies.
- **Where they come from** (values at the peak, 125 entities):
  - JSON.parse, 0.58 MB. HA's WebSocket messages, parsed by the page, are 0.30 MB; `Response.json()` of fetched files, the translation tables at 125 entities, is 0.28 MB. With their keys (0.30 MB of atoms) the translation tables hold about 0.58 MB.
  - Code constants read with function bodies, 0.50 MB: the CSS and template strings of Lit's `css` and `html`. These are code, not run-time data (code-to-store.md covers them).
  - Built-ins such as `toLowerCase`, `join`, `concat` (template literals) and `split`, 0.30 MB.
  - Host-made strings, 0.20 MB: the cssText of each constructed sheet rule is 0.12 MB, event-listener types 0.04 MB.
  - Concatenation, 0.04 MB; number-to-string, 0.001 MB.
  - The atoms are code names (0.64 MB, read with bodies) and JSON object keys (0.42 MB, nearly all dotted translation keys).
- **Nothing reaches the 0.5 MB build bar alone, so nothing was built.** The ranked candidates, measured at the peak on the device-like build (125 / 500 entities):
  1. **JSON.parse strings sized when they are made: 0.32 / 0.41 MB.** The JSON string parser starts every string in a 48-character buffer (a 72-byte block), and the compact arena never moves a block to a smaller class when it shrinks. A 4-letter state therefore holds 72 bytes where 32 would do. About half of all JSON.parse string bytes are this slack, keys included.
  2. **Reuse an existing atom for an equal value: at most 0.15 / 0.20 MB.** Counted at tight sizes, after fix 1:
     - JSON.parse values equal to an atom: 0.08 / 0.12 MB;
     - host-made strings, event types and the like: 0.07 MB, of which listener types (0.04 MB) overlap design 3;
     - built-ins add 0.06 / 0.07 MB, which this mechanism does not reach.

     It is an upper bound, because the atoms were matched in the snapshot, not when each string was made.
  3. **Host: keep constructed-sheet rule text out of the JS heap: 0.12 MB; listener types as atoms: 0.04 MB.**
  4. **Measured zero, drop:**
     - narrowing 16-bit strings: no 16-bit string holds only Latin-1, and 16-bit strings are 1.7 % of value bytes;
     - rope policy: 13 rope nodes are live;
     - number-to-string;
     - substring slices: none are live;
     - sharing DOM text and attributes with JS: `getAttribute`, `textContent` and the like keep 0.002 MB, because the page rarely reads DOM text back;
     - large payloads kept in the store: the run-time strings over 1 KB are code constants (CSS), and no fetch or WebSocket payload stays alive as one string.
- **Recommendation:**
  - Build 1 as a small fork change. It is generic (every page that parses JSON benefits), it avoids an allocation rather than freeing one, and it should cost no speed.
  - Build 2 only if the owner wants the 0.2 MB.
  - Neither is worth the full gate on its own merit as a memory lever (they are 1.3 % and 0.9 % of the peak). Don't bundle them to clear the bar.
  - The large string items left are code (constant strings and atoms read with bodies, 1.1 MB). They belong to the code-to-store designs, not to this node.
- **A finding on the way: the wasm32 yardstick counts 8 bytes per string that the device does not have.**
  - QuickJS compiles `ENABLE_DUMPS` unless `NDEBUG` is set. Then every `JSString` carries the `JS_DUMP_LEAKS` list link: 28 bytes of header instead of 20.
  - The P4 builds QuickJS with `NDEBUG` (`disable-assertions`, crates/embedded-browser-js/Cargo.toml); `measure` and the bench on wasm32 do not.
  - With `disable-assertions` the same run peaks at **24.01 MB against 24.31 (125 entities) and 25.05 against 25.47 (500)**, requested bytes, same caps, the same checks passing. Every ha-fit and J2 figure so far carries this 0.30 to 0.42 MB.
  - **Owner decision:** build `measure` with `disable-assertions` (it moves every baseline once). The crate's Cargo.toml says `NDEBUG` also compiles out `JS_ComputeMemoryUsage`, so reports built on it would read nothing; this was not tried. **Done since (2026-12-07):** the wasm32 builds use `NDEBUG`, and `JS_ComputeMemoryUsage` still reports; the comment was wrong (ha-fit.md, "The yardstick built like the device").

## Method

**Instrumentation (measurement only, not for merge).**
- Branches:
  - fork: `lhns/quickjs-ng` `runtime-strings-census` (`d145b1b`) and `lhns/rquickjs` `runtime-strings-census` (`6e477c2`);
  - this repo: `runtime-strings-census` (`6668201`), the dump calls and `tools/measure/string-census/` (the analysis script `sc.py` and the run script).
- `QJS_STRING_CENSUS` (on with `QJS_CODE_CENSUS`, so `--features ...,ha-fit-code-census`) keeps a pointer table of every live string and rope. Its hooks sit exactly where QuickJS links and unlinks its `JS_DUMP_LEAKS` string list: allocation, free, atom creation from a copy, `StringBuffer` begin and end. A rope is added when it is made and removed when it is freed.
- **The table lives in the C library's own `malloc`**, outside the JS heap and outside `measure`'s counting allocator, so the census does not change what it measures. The capped runs pass the same checks at the same caps. Their bytes were not compared with an uninstrumented build of the same head.
- Per string the census records:
  - **The innermost frame:** the native function being called (by its `name`), else the bytecode function (name, file and line), else "no frame" (the host calling in).
  - **A site:**
    - JSON.parse (the built-in and `JS_ParseJSON`, which the host's `Response.json()` uses);
    - the host API (`JS_NewStringLen`, `JS_NewStringUTF16`);
    - concatenation;
    - rope flattening;
    - number to string;
    - compile;
    - bytecode or body read;
    - substring;
    - atom from C chars;
    - other (a `StringBuffer` in a built-in).
  - An allocation sequence number, for lifetime.
- `JS_StringCensusDump` writes each string's kind (value, atom, symbol, slice, regexp bytecode), length, encoding, reference count, block size (the arena class it occupies) and contents.
- **Sizes are block sizes:** what the compact arena gives the string (its class, 8-byte steps to 128, then 16 and 32), or the request for blocks over 512 bytes. "Tight" is the class the string's own bytes need (header + characters + NUL).

**Runs:**
- ha-fit as code-to-store.md's chunk 3: composed `store,intl,idb,strips`, `--features ha-fit-native-intl,ha-fit-shadow-dom,ha-fit-record-atoms,ha-fit-code-census`, wasm32 under Node 26 in a Linux container, the tapes of ha-fit.md.
- Each wasm has its own uncapped primed store, then one run at the cap: `page_heap` 30.5 MB at 125 entities, 32 MB at 500.
- The device-like rows add rquickjs's `disable-assertions` (NDEBUG, as on the P4; header 20 B).
- "At the peak" is the last dump taken whenever the allocator's peak had grown by 32 KB (above 23 or 24 MB), so to a tick. At 125 entities the last one fell in the tap (180 s of engine time).
- Checks pass in every run: refused 0, problems 0, nodes 5 996 / 6 170, the dialog and the push.
- J2: the bench example with the census, dumped at each page's end, without NDEBUG (header 28 B).

**Against other counts.**
- This census is the same head as ha-fit.md's combined run (main `e394194`, `ha-fit-record-atoms` on).
- That run's JS heap holds strings 1.43 / 1.57 MB and atoms 1.40 / 1.42 MB at the peak (125 / 500 entities), counted by `JS_ComputeMemoryUsage` on the yardstick build (header 28 B).
- The atoms agree with this census on the same build: 1.32 MB of string atoms and 0.07 MB of symbols at 125, so 1.39 MB.
- The values differ (1.80 MB here at 125). `JS_ComputeMemoryUsage` counts the strings it reaches through object properties, by length. This census counts every live string block: it also includes strings held only by closures, the stack, constant pools and the host, plus block rounding.
- The tables below use the device-like build. The figures at the peak and at rest are given apart.

## Census at the peak (device-like build, header 20 B)

### By kind

| kind | 125: count | 125: MB | 500: count | 500: MB |
|---|---|---|---|---|
| value strings | 21 258 | 1.637 | 24 819 | 1.939 |
| string atoms | 22 724 | 1.144 | 23 577 | 1.198 |
| symbols | 2 275 | 0.052 | 2 340 | 0.054 |
| regexp bytecode (as strings; their code 0.023 MB apart) | 44 | 0.001 | 44 | 0.001 |
| rope nodes | 13 | 0.000 | 13 | 0.000 |
| slices | 0 | 0 | 0 | 0 |
| **all** | **46 314** | **2.836** | **50 793** | **3.193** |
| at rest | 44 897 | 2.780 | 48 709 | 3.010 |

### Values by origin (MB)

| site | frame | 125 | 500 | what it is |
|---|---|---|---|---|
| JSON.parse | `JSON.parse` called by the page | 0.30 | 0.46 | WebSocket messages: entity ids, states, attributes (`'demo'`, `'device'`, `'Off'`, ULIDs) |
| JSON.parse | host `Response.json()` | 0.28 | 0.39 | fetched JSON: the translation files' values (`'Entities'`, `'Style'`, …); at 500 also 0.13 MB of a file being parsed at the peak |
| body read | while reading a function body | 0.50 | 0.50 | constant-pool strings: Lit `css` / `html` texts (the code census's "constant strings in pools", 0.36 MB, and template strings) |
| built-ins (`StringBuffer`, other) | `toLowerCase`, `join`, `concat`, `bind` names, `toISOString`, … | 0.22 | 0.24 | case-folded keys, joined class lists, template-literal results (`concat`), `'bound …'` names |
| host API | `replaceSync` | 0.12 | 0.13 | one string per rule of each constructed sheet: `set_rules` (host/shadow.rs) keeps the rules as a JS array in the sheet's state, beside the page's own CSS text |
| host API | `addEventListener` | 0.04 | 0.05 | the event type, one string per listener (`'click'` 156 times) |
| host API | other (`attachShadow`, `getAttribute`, no frame) | 0.03 | 0.03 | `getAttribute` 0.002 MB; DOM text read back into JS is negligible |
| substring | `split`, `exec`, `substring` | 0.09 | 0.09 | |
| concatenation | bytecode `+` | 0.04 | 0.04 | |
| rope flattening, number to string | | 0.01 | 0.01 | |

Atoms: read with bodies 0.64 MB (code names); JSON.parse keys 0.42 MB at 125 and 0.47 at 500, 90 % of them dotted translation keys (`component.backup.entity.event…`); host 0.04 MB.

### Encoding, size, duplicates, lifetime

- **Encoding:**
  - values: 98.3 % of the bytes are 8-bit; 16-bit 0.028 MB (222 strings);
  - no 16-bit string holds only Latin-1, so narrowing saves 0;
  - 16-bit strings with under 5 % characters above Latin-1: 0.020 MB.
- **Size (values, 125):**
  - by count, 69 % are at most 16 characters (0.66 MB);
  - by bytes, a third are strings over 1 KB (0.38 MB, 118 strings, nearly all code CSS);
  - the 20-byte headers of the values are 0.41 MB.
- **Block slack** (block size over the tight class): 0.32 MB at 125 and 0.41 at 500. **All of it is JSON.parse** (values 0.26 / 0.33, keys 0.06 / 0.08); every other string sits in its tight class. J2 pages: 3 KB each.
- **Duplicates** (same contents held more than once, extra copies at block size):
  - 0.51 MB at 125 and 0.64 at 500, of which 0.30 / 0.39 are values equal to an existing atom;
  - at tight sizes (after the slack fix) they are about 0.21 / 0.27 equal to an atom (all sites) and 0.15 / 0.17 equal only to other values;
  - the copies are mostly short identifiers (58 %), and JSON.parse makes 55 % of them.
- **Lifetime:**
  - 98 % of the peak's string bytes are still live at rest at 125 entities (0.06 MB gone: atoms of evicted bodies), and 94 % at 500 (0.18 MB gone: 0.13 MB from a JSON file parsed at the peak, the rest atoms of evicted bodies);
  - strings live with the app's data model, not as temporaries;
  - a design that drops strings later would find little to drop: at most 0.18 MB, and only part of that would show at the peak.

### J2 corpus (at each page's end, header 28 B)

| page | strings | MB | values / atoms (MB) | JSON.parse values | slack |
|---|---|---|---|---|---|
| dashboard | 2 448 | 0.105 | 0.027 / 0.077 | 0.007 | 0.003 |
| Tasmota | 2 401 | 0.102 | 0.026 / 0.076 | 0.006 | 0.003 |
| ESPHome | 2 430 | 0.104 | 0.028 / 0.076 | 0.008 | 0.004 |
| htmx | 3 128 | 0.134 | 0.030 / 0.103 | 0.006 | 0.003 |

The small pages hold about 0.1 MB of strings, three quarters of it the stub's and built-ins' atoms; there is nothing to gain there, and nothing a change above would make worse.

## Designs, ranked

| # | design | peak saved, 125 / 500 | at rest | kind | cost | risk | generality |
|---|---|---|---|---|---|---|---|
| 1 | **JSON.parse strings sized when made**: a string without escapes is made straight from its source span at its length; one with escapes keeps the buffer, which `string_buffer_end` then moves to the tight class when that is smaller | **0.32 / 0.41** | same | avoids the allocation (the common path allocates once, tight) | a few dozen lines in `json_parse_string` and `string_buffer_end` | low: the same string contents, a test that counts block sizes | every page that parses JSON |
| 2 | **Equal values reuse an existing atom**: JSON.parse and the host API look a short string up in the atom table (lookup only, no new atom) and return the atom's string | ≤ 0.15 / 0.20 | same | avoids the copy | a hash and a lookup per short string (≤ 32 characters keeps 96 % of it) | low to medium: atoms as values exist already (`JS_AtomToString`); the speed cost needs the P4 gate | every page |
| 3 | **Host: no JS copy of constructed-sheet rule text** (keep the rules in the engine and make `cssRules[i].cssText` when it is read), **listener types as atoms** | 0.12 + 0.04 | same | avoids the copy | host code (`js-shadow-dom` sheets, the event registry) | low | pages with constructed sheets and many listeners |
| 4 | hash-consing of all values (a dedup table) | 0.15 / 0.17 more than 2 | | avoids the copy | a table per string; churn | medium | |
| — | narrowing 16-bit strings | 0 | | | | | |
| — | rope flattening policy | 0 | | | | | |
| — | DOM text/attribute storage shared with JS | ≤ 0.01 | | | | | |
| — | large payloads kept in the store | 0 (the large strings are code constants) | | | | | |

- **Fork mechanisms checked against 1 and 2:**
  - 1 makes ordinary `JS_STRING_KIND_NORMAL` strings, so slices, atoms-in-place (a JSON key becomes an atom without a copy, `__JS_NewAtom`), ropes and the compact arena see nothing new. The move in `string_buffer_end` is a `malloc`, a `memcpy` and a `free` of a block that the next string buffer takes again at once. The arena's high-water mark does not grow.
  - 2 returns `js_dup` of an atom's `JSString`, which `JS_AtomToString` already does for every property-name read. An atom's string is refcounted like any value, and it frees its atom when the last reference goes.
- **Why 1 is the one to build, if any:** it is the only design whose saving comes from not allocating at all on the common path, which is the kind that shows in full at the peak (template sharing showed 100 %). Its share grows with the data a page parses (0.41 MB at 500 entities). It is still under the 0.5 MB bar on this page, so this node stops at the design. Expected at the peak if built: 0.3 to 0.4 MB requested, about 1.4 % of the peak.

## Design 1, built and measured

The owner chose design 1 (2026-12-07). Fork `lhns/quickjs-ng` `0811630` and `lhns/rquickjs` `8f5e719a`, branches `json-string-size` (ADR 0009 amendment):
- A JSON string of printable ASCII without escapes is made from its source span at its length.
- Any other string gets a buffer of its source length.

**ha-fit** (composed `store,intl,idb,strips`, `--features ha-fit-native-intl,ha-fit-shadow-dom,ha-fit-record-atoms`, wasm32 in Node 26 in a Linux container):
- Each build has its own primed store and runs at main's floors, 26 MB at 125 entities and 27.5 MB at 500 (ha-fit.md, the combined measurement).
- Before is main at `4f8c7ee`. TLSF is the replay of every block through ESP-IDF 5.5's TLSF (`tlsf_replay.c`).
- MB:

| | TLSF peak | TLSF at rest | TLSF high-water | free below it | requested peak / at rest | JS heap |
|---|---|---|---|---|---|---|
| 125, before | 24.77 | 24.41 | 25.80 | 0.97 | 24.29 / 24.06 | 15.86 |
| 125, after | **24.45** (−0.32) | **24.10** (−0.31) | 25.63 | 1.10 | 23.98 / 23.75 | 15.55 |
| 500, before | 25.96 | 25.41 | 27.20 | 1.47 | 25.47 / 25.05 | 16.67 |
| 500, after | **25.53** (−0.43) | **24.99** (−0.42) | 26.56 | 1.27 | 25.04 / 24.63 | 16.25 |

- **The saving shows in full at the peak:** −0.32 and −0.43 MB of TLSF peak, 100 % and 105 % of the census's 0.32 and 0.41 MB. The allocation is avoided, not freed later.
- **Checks:** probes, nodes (5 996 / 6 170), the push and the dialog as before; refused 0, problems 0.
- **Floors:** 500 entities passes at 27 MB, one step under main's 27.5. 125 entities still needs 26: at 25.5 the page comes up short (5 241 nodes, one refused write). The floor follows the facade's charges, which this change does not touch.

**J2 corpus** (the bench on wasm32, lazy bodies, before / after, bytes):

| page | peak | end |
|---|---|---|
| dashboard | 305 897 → 298 651 (−7 246) | 286 713 → 286 265 |
| Tasmota | 401 981 → 385 589 (−16 392) | 382 693 → 382 693 |
| ESPHome | 321 811 → 305 419 (−16 392) | 301 579 → 285 187 |
| htmx | 797 567 → 797 567 | 742 183 → 758 575 (+16 392) |

- **No peak rises.**
- htmx's end grows by four arena pages (16 KB). Its strings land in smaller classes, whose arenas were not yet open. Its peak is unchanged.

**Fork suites:**
- `tests.conf`: 0 errors.
- test262 fast subset: 52 known errors in 81 192 runs, the same as stock.
- Builds: stock; lazy with record atoms; forced under ASan; stressed under ASan; stressed `-m32`.
- `json-string-test` passes in each build (40 B per string on 32-bit) and failed before the change (96 B on x86-64).
- `lazy-record-test` and `lazy-pin-test` pass under ASan (forced, record atoms).

**Speed:** `cross-p4` in CI (below, PR).

## Design 2, built and measured

Fork `lhns/quickjs-ng` `d0885f5` and `lhns/rquickjs` `2c610128`, branches `string-atom-reuse` (the change `bfaaedc` merged with `embedded-browser-patches`; ADR 0009 amendment).

**Where it pays, from the census.** The census dumps (device-like build, at the peak) record each string's allocation sequence number, atoms included. A value can share an atom only if the atom already existed when the value was made. Counting those values at their tight size, at 125 / 500 entities:
- JSON.parse values: 0.055 / 0.098 MB (`'demo'`, `'device'`, `'on'`, `'off'`, ULIDs; nearly all from WebSocket messages);
- host-made strings: listener types 0.027 / 0.032 (design 3's), `attachShadow`'s `'open'` 0.009, the rest 0.016;
- built-ins: `toLowerCase` 0.032 (attribute names that were already lower case) and substrings 0.022, which a lookup at creation from bytes does not reach;
- values made before their atom: 0.04 MB, which no lookup at creation can share.
- The JSON matches are nearly all at most 32 characters (0.052 of 0.055 MB); the longer host matches are module URLs (0.011 MB).

So the hook sits where a string is made from bytes and the bytes are at hand: JSON.parse's fast path (design 1's) and `JS_NewStringLen`. A hit allocates nothing. Sharing at GC was not built: the census found 98 % of the bytes still live at rest, and a GC pass cannot repoint the holders of a value.

**What changed:**
- A JSON string of printable ASCII without escapes, and a plain-ASCII string from `JS_NewStringLen`, of at most 32 characters, is the string of an equal string atom when one exists, not a copy. The lookup hashes the characters and never makes an atom.
- **JS semantics:** a string's identity is not observable, and QuickJS already hands out atoms' strings as values (`JS_AtomToString`, `Object.keys`). The value's reference counts on the atom's string, so the atom lives until its last atom or value reference goes and is freed then.
- **A latent bug fixed on the way:** in-place concatenation (`a + b` with `a` held once and room in its block) appended to an atom's string that a value held alone. The atom's contents then no longer matched its hash, and an equal string found a different atom: `o[s]` missed a property named by the same text. The fork before this change, like upstream, reaches it through `Object.keys`; `string-atom-test` failed on it before for most lengths from 2 to 38. Concatenation now copies when the left string is an atom.

**ha-fit** (as design 1; NDEBUG). Before is main `aedfb40` (objects 40 bytes on 32-bit, #143); both at main's floors, 25 MB at 125 entities and 26 at 500. MB:

| | TLSF peak | TLSF at rest | TLSF high-water | requested peak / at rest | JS heap |
|---|---|---|---|---|---|
| 125, main | 23.44 | 23.08 | 24.79 | 22.96 / 22.74 | 14.53 |
| 125, design 2 | **23.34** (−0.093) | **22.99** (−0.093) | 24.77 | 22.87 / 22.64 | 14.43 |
| 500, main | 24.45 | 23.91 | 25.63 | 23.96 / 23.55 | 15.17 |
| 500, design 2 | **24.30** (−0.156) | **23.75** (−0.156) | 25.35 | 23.81 / 23.40 | 15.01 |

- **Against the stop rule (under 0.08 MB at the peak):** 0.093 MB at 125 entities (23.4364 → 23.3437 MB, replay at four decimals) and 0.156 at 500. On main before #143 (`ffa467b`) it measured 0.095 / 0.16.
- **On the final head, on top of design 3** (main `99cb926`, which has #144 and #147, against this branch merged with it, at main's floors 25 / 26 MB): TLSF peak 23.14 → 23.07 MB (−0.078) at 125 entities and 24.11 → 23.98 (−0.127) at 500; at rest 22.79 → 22.71 and 23.55 → 23.43; requested peak 22.67 → 22.59 and 23.62 → 23.50; JS heap 14.23 → 14.16 and 14.82 → 14.70. Floors 24.5 / 25.5 MB for both: the 0.08 / 0.13 MB fall inside one 0.5 MB step on this head (against `aedfb40`, without #144, design 2 alone moved both floors down one step, below). J2 peaks byte-identical. Before #147 the same pair measured −0.062 / −0.124. Both designs together against main before them: −0.215 / −0.312 MB. At 125 entities design 2's own share is at the 0.08 bar once design 3 is in; the owner took it for the bytes and the concatenation fix.
- **Reading QuickJS's own counts after this change:** `JS_ComputeMemoryUsage` counts an atom's string under atoms and leaves it out of `str_count` / `str_size`, and the census counts it as an atom too. A value that now shares an atom's string therefore moves from the strings row to the atoms row (it is no longer counted at all, since the atom was already counted). The strings rows of the census and of ha-fit's census line fall by more than the bytes saved; compare TLSF or requested bytes, not those rows.
- **Floors:** 24.5 MB at 125 entities and 25.5 at 500, one 0.5 MB step under main's 25 / 26 (the search of ha-fit.md, `--jobs 4`; one step below fails at both sizes).
- **Checks:** nodes 5 996 / 6 170, refused 0, problems 0, the push and the dialog.
- **J2 corpus** (bench, wasm32, lazy bodies): peaks and ends byte-identical to main (peaks: dashboard 272 761, Tasmota 352 797, ESPHome 272 627, htmx 781 167).

**Speed.** The P4 speed suite renders pages and parses no JSON, so its gate cannot see this change. A `JSON.parse` benchmark of the fork (x86-64, `-O2`, compact arena, instructions counted by callgrind, 20 000 strings, the same build before and after):

| payload | instructions, before → after |
|---|---|
| unique 15-character strings (every lookup misses) | +13.6 % (about 135 more per string) |
| strings equal to atoms (every lookup hits) | −15 % |
| objects shaped like HA's states (keys hit, values mixed) | −7.8 % |

A miss costs a hash of up to 32 characters and a bucket walk. A hit, and every repeated JSON key, now skips an allocation and a free; keys used to be copied and then dropped for the existing atom. On a page whose JSON repeats its keys the change runs faster.

`cross-p4` in CI (P4 in QEMU, instruction counts): the speed suite within 0.8 % of main on every page and phase, and the JS corpus's compile, run and event times unchanged.

**Fork suites:**
- `tests.conf`: 0 errors. test262 fast subset: 52 known errors in 81 192 runs, as stock.
- Builds: stock; lazy with record atoms; forced under ASan and UBSan; stressed under ASan and UBSan; stressed `-m32`.
- `string-atom-test` passes in each build and failed before (48 B per string equal to an atom, and the concatenation case); `json-string-test` still passes.
- `lazy-record-test` and `lazy-pin-test` pass under ASan (forced, record atoms).
- The crate's own tests with the fork (`cargo test -p embedded-browser-js --all-features`) pass, including those that count atoms after eviction.

**Not built, for the owner:** `toLowerCase` and `toUpperCase` could return their argument when no character changes (0.032 MB at 125 entities). That avoids an allocation without any lookup, but it is a separate change.

## Decisions for the owner

1. **Build design 1 (JSON strings sized when made) as a small fork change below the 0.5 MB bar?** It is 0.32 / 0.41 MB at the peak, generic, low risk, and should cost no speed. Recommended, but as its own small change, not as this node's build.
2. **Build `measure` and the wasm bench with `disable-assertions`?** That makes the yardstick count strings as the device does, −0.30 / −0.42 MB on every ha-fit row, once. **Done** (ha-fit.md, "The yardstick built like the device": TLSF peak −0.39 / −0.41 MB, floors one step lower).
3. Design 2 (reuse atoms, at most 0.15 / 0.20 MB) and the host items (3, 0.16 MB) only if that is worth a speed check. **Design 3 built** (below): −0.15 / −0.19 MB at the TLSF peak.

## Design 3, built and measured

Host only, plus one Blitz accessor (ADR 0009, amendment "a constructed sheet's rules read back from the engine"; Blitz `1133a834`, branch `host-string-copies`). With `js-shadow-dom`:
- **Constructed sheets keep no JS copy of their rules.** `replaceSync` and `replace` split the text, drop `@import` and hand the rules to the engine, as before. The sheet's state no longer keeps one JS string per rule. `cssRules`, `insertRule` and `deleteRule` read the rules back from the parsed sheet (`DomApi::sheet_rules`, Blitz `sheet_rule_texts`).
  - **Behaviour change:** `cssText` is the serialized form, as in browsers (`p { color: red; }`, not the page's spelling), and a rule the engine cannot parse is not in `cssRules`.
  - The shim (`js-shadow-shim` without `js-shadow-dom`, the S3) keeps its per-rule strings: it builds its scoped `<style>`s from them.
- **A listener's type is its atom's string.** `addEventListener` stores `Atom::from_str(type)`'s string, so all `click` listeners share one string, usually the page's own literal.

**Holding the page's string is not enough.** A first version kept the string the page passed to `replaceSync` instead of the rules. It saved 0.04 / 0.07 MB, not 0.16. The census showed why: 91 of HA's sheets get `text.replace(...)`, a temporary the page drops (0.104 MB of `[Symbol.replace]` results then lived on in the sheets). Only reading the rules back from the engine removes the bytes. A probe that kept nothing at all measured the same as the built version.

**ha-fit** (as design 1: composed `store,intl,idb,strips`, `--features ha-fit-native-intl,ha-fit-shadow-dom,ha-fit-record-atoms`, NDEBUG, wasm32 in Node 26 in a Linux container, TLSF replay). Before is main `aedfb40` (objects 40 bytes on 32-bit, #143); both at main's floors, 25 MB at 125 entities and 26 at 500. MB:

| | TLSF peak | TLSF at rest | TLSF high-water | requested peak / at rest | JS heap |
|---|---|---|---|---|---|
| 125, main | 23.44 | 23.08 | 24.79 | 22.96 / 22.74 | 14.53 |
| 125, design 3 | **23.28** (−0.15) | **22.93** (−0.15) | 24.66 | 22.81 / 22.58 | 14.37 |
| 500, main | 24.45 | 23.91 | 25.63 | 23.96 / 23.55 | 15.17 |
| 500, design 3 | **24.27** (−0.19) | **23.71** (−0.20) | 25.40 | 23.78 / 23.35 | 14.96 |

- **On main before #143** (`ffa467b`, floors 25.5 / 26.5) the same change measured −0.17 / −0.21 MB at the TLSF peak.
- **Floors:** 24.5 MB at 125 entities and 25.5 at 500, one 0.5 MB step under main's 25 / 26 (the search of ha-fit.md, `--jobs 4`; one step below fails at both sizes).
- **The census at rest (125 entities, first version):** host-made values fall from 0.200 to 0.037 MB (`replaceSync` 0.123 and `addEventListener` 0.040 gone), while `[Symbol.replace]` results grow by 0.104 MB; the built version removes those too (the table above).
- **Checks:** nodes 5 996 / 6 170, refused 0, problems 0, the push and the dialog, as before.
- **J2 corpus** (bench, wasm32, lazy bodies): peaks and ends byte-identical to main (peaks: dashboard 272 761, Tasmota 352 797, ESPHome 272 627, htmx 781 167).
- **Tests that failed first:** `a_sheet_keeps_no_copy_of_its_text_in_the_js_heap` (the JS heap grew 270 KB for a 70 KB text the page dropped; now under 24 KB) and `listeners_of_one_type_share_its_string` (300 listeners added 300 strings; now none). Blitz: `a_sheet_gives_its_rules_back_serialized`.
- **Speed:** `cross-p4` in CI (P4 in QEMU, instruction counts): the speed suite and the JS corpus's compile, run and event times within 0.1 % of main (one 2-count rise on a 119-count phase).

## Rerun

- Build the census: this repo's branch `runtime-strings-census` (it pins `lhns/rquickjs` `6e477c2`; let cargo update the lock), `--features ha-fit-native-intl,ha-fit-shadow-dom,ha-fit-record-atoms,ha-fit-code-census`, wasm32 as ha-fit.md's Rerun. Main's wasm32 builds are device-like since 2026-12-07; on the census branch, add `disable-assertions` to the `rquickjs` features in crates/embedded-browser-js/Cargo.toml.
- Run: `tools/measure/string-census/run-sc.sh <wasm> <entities> <page_heap MB> <tag> <min peak bytes>`. It primes a store uncapped, then runs at the cap with `HA_FIT_SC_DIR` and `HA_FIT_SC_MIN` and writes `sc-peak|load|push|end|rest.bin`.
- Read: `HDR=20 python3 sc.py sc-peak.bin sc-rest.bin` (use `HDR=28` without `NDEBUG`).
- The bench writes `sc-<page>.bin` with `HA_FIT_DATA=<dir> HA_FIT_SC_DIR=/data`.
