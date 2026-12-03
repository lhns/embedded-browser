# Native `Intl` (feature `js-intl`, ADR 0021)

QuickJS has no `Intl`, and sites that find none load formatjs polyfills (Home Assistant's cost
18 MB of heap). With `js-intl` the host defines the global `Intl` natively: English data in
flash, no heap per zone or per table. On with the P4's `js`; off on the S3 (flash), which can opt in
with the board feature `js-intl`. Without the feature there is no `Intl` and the image is unchanged.

## What is covered
- `Intl.getCanonicalLocales`, `supportedValuesOf`, and `DateTimeFormat`, `NumberFormat`,
  `PluralRules`, `RelativeTimeFormat`, `ListFormat`, `DisplayNames`, `DurationFormat`, `Collator`,
  `Locale`, each with its prototype members (`formatToParts`, `formatRange(ToParts)`,
  `resolvedOptions`, the `Locale` getters and `get*` methods) and `supportedLocalesOf`.
  `DateTimeFormat`, `NumberFormat` and `Collator` are callable without `new`; `format` and
  `compare` are getters answering one bound function per instance.
- `Date.prototype.toLocale{,Date,Time}String`, `Number.prototype.toLocaleString`,
  `BigInt.prototype.toLocaleString` and `String.prototype.localeCompare` go through the same
  code (their QuickJS versions are replaced).
- formatjs's own `should-polyfill` functions (`src/host/tests/formatjs_should_polyfill.js`) all
  answer "no polyfill needed" for no locale, `en`, `en-US`, `en-GB` and `de`.
- The default time zone is `Config::time_zone` (IANA name, `UTC` by default, `UTC` for an
  unknown name); `navigator.language` and the default locale are `en`.

## Deviations
- English data for every locale. Data exists for `en` (US) and `en-GB`; any other well-formed tag
  negotiates to `en`. `supportedLocalesOf` keeps every well-formed tag (RangeError for a malformed
  one), because formatjs loads its polyfill for any locale it drops.
- Zones use the current rules only (`tz.bin`: names, links, countries and each zone's POSIX TZ
  rule). Dates before a zone's last rule change use today's rules. Zones whose TZif lists
  transitions beyond the table's date (Cuba, Gaza, Hebron) also keep those from one year before
  to 15 years after it, explicitly (`tz.bin` v2), and follow the footer rule after that (Gaza and
  Hebron's Ramadan-driven changes past 2041 are approximated by the footer). `Date`'s own local time (`getHours`, `toString`) comes from libc's
  `TZ`, not `Config::time_zone`: the real boards (`boards/shared-real/app.rs`) read the NVS key
  `tz` (an IANA name, default `UTC`) into `Config::time_zone` and, with the zone table
  (`js-intl`, the P4), give libc `TZ` and `tzset` from `embedded_browser_js::posix_tz(name)`, the
  zone's POSIX rule. On the S3 (no `js-intl`) `posix_tz` is `None`, `TZ` stays unset and `Date`
  is UTC. Compile-only: no board has run it; newlib's handling of `<+03>3`-style names is
  unverified.
- `supportedValuesOf("timeZone")` lists the 345 primary identifiers (452 names with links).
- `Collator` approximates the UCA: NFKD folding of the Latin letters (Latin-1 to Latin Extended Additional), punctuation before digits
  before letters, accents, then case. No other scripts, no tailorings.
- `getCanonicalLocales("en-u-aa-yes")` keeps `yes` for a key that is not boolean (Node drops
  it; formatjs's probe requires it kept); `en-atom1` stays a variant.
- `Intl.Locale.prototype.getWeekInfo()` has `firstDay` and `weekend` only (no `minimalDays`).
- `DurationFormat` takes NaN fields as zero.
- The `format` and `compare` bound functions are named `""` and have `length` 1 and 2, as in the
  spec; `new.target` subclassing of the constructors is not supported.

- Limits on page input (nothing the watchdog cannot interrupt may scale with it):
  a numeric string of more than 4096 characters, 1000 significant digits or an exponent beyond
  1000 (and a BigInt of more than 4096 digits) is read as the JS number, not exactly; `0x`/`0o`/`0b`
  strings are exact up to 1000 decimal digits, else an f64 fold. A `locales` array-like longer
  than 1000 is a RangeError (`Too many locales`); a `ListFormat` list longer than 100000 items
  too (`Too many list items`); a language tag longer than 255 characters is an invalid tag, and
  RangeError messages show at most 64 characters of the input. `format()` builds its text
  directly (one integer part), `ListFormat` walks the iterator without keeping the list, and
  `Collator.compare` streams collation elements in constant memory.
- A lone surrogate in a string argument reads as U+FFFD (V8 keeps it in `ListFormat` output);
  `localeCompare` sorts U+FFFD last, as ICU does.
- Date formatting differences from Node that remain: an hour with seconds but no minute
  (Node prints an ICU fallback, `12 AM UTC (second: 0)`); `formatRange` of 2-digit fields is
  matched for time-only and date-only ranges in `en`, not for ranges that carry both a date
  and a time.

## Regenerating the tables
Tools in `tools/intl/` (generated files say so in their first lines):
- `python3 tools/intl/gen_tz.py <tzdata wheel>` writes `src/intl/tz.bin` (15.4 KB, pinned
  `tzdata` 2026.6 wheel).
- `node tools/intl/gen_cldr.mjs` writes `src/intl/data.rs` (English strings of CLDR via Node's ICU)
  and `python3 tools/intl/gen_collation.py` writes `src/intl/collation_data.rs`.
- `node tools/intl/gen_fixtures.mjs <tzdata wheel>` writes the test fixtures under
  `src/intl/fixtures/` (Node's answers; tests need neither Node nor Python).

## Sizes
- Flash: tables are `static` data read in place (`tz.bin` 15.4 KB; `data.rs` and
  `collation_data.rs` are the largest sources, 219 KB and 20 KB of text). The image cost on
  `p4-function-ev-real` is +357,152 bytes (+349 KB; CI size gate, PR #108): code +186 KB, tables and strings +171 KB, DRAM unchanged. The S3 is not measured.
- Heap: the install costs 14.1 KB of the JS heap (the namespace, nine constructors and prototypes,
  the `Locale` getters; methods are lazy rows). A formatter is about 300 bytes. A formatter for each
  of the 345 zones, used and dropped, leaves the heap where it was (`host/tests/intl.rs`).
