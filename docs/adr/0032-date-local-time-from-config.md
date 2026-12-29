# 0032. Date's local time from `Config::time_zone`, through a QuickJS hook

Status: Proposed
Date: 2026-12-29

## Context
- `Intl` defaults to `Config::time_zone` (ADR 0021), but QuickJS's `Date` asked the C library (`localtime_r`; on Windows the current bias, whatever the date). On a computer in Berlin a page saw `getTimezoneOffset()` -60 next to `resolvedOptions().timeZone` `UTC` (PR #201). The boards' way out, `TZ` and `tzset` from the zone's POSIX rule, was process-wide, unverified on newlib, and nothing on the S3 or the host.
- Home Assistant's frontend formats dates with both, so they must agree.

## Decision
- **One zone, one resolver.** `Config::time_zone` is the zone of `Date` and `Intl`. `embedded-browser-js` resolves it in one place (`src/zone.rs`): with the zone table (`js-intl`, the P4) an IANA name or a UTC offset, exactly as `Intl` parses it; without the table (the S3) a POSIX TZ rule (`CET-1CEST,M3.5.0,M10.5.0/3`, about 2 KB of code, no data). Anything else is UTC for both.
- **A runtime hook in our QuickJS-ng fork:** `JS_SetTimezoneOffsetFunc(rt, func)`. `Date` asks `func(ctx, ms, is_local)` for UTC minus local time instead of the C library. The host sets it and answers from the page's `Config::time_zone`. A local time being converted (`new Date(y, m, d)`, setters, `Date.parse` of a local string) is passed as such and resolved as the spec's UTC(t): a repeated time is its first instant, a skipped one takes the offset from before the change.
- **The embedder fills the config:** boards from the NVS key `tz` (a name on the P4, a POSIX rule on the S3), the desktop from the computer's zone (`iana-time-zone`, desktop only), the simulator and the yardsticks keep the default `UTC`. Boards no longer set libc `TZ`.

## Consequences
- `Date` and `Intl` agree by construction, on every target and whatever the machine's zone, so tests are deterministic. The libc `TZ` path and its open newlib question are gone (`posix_tz` removed).
- On the P4 a POSIX rule is not a zone (the table names zones); on the S3 a name is not (no table): each is UTC there.
- `toString` shows the offset (`GMT+0100`), not a zone name, as before.
- One more fork patch to carry (a dozen lines of C, an api-test), and one desktop-only dependency (`iana-time-zone`, MIT OR Apache-2.0; `windows-core` on Windows).
