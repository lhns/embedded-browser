// Generates the test fixtures of the native Intl under crates/embedded-browser-js/src/intl/fixtures/
// from Node's Intl (the oracle) and Python's zoneinfo (time zones).
//
//   node tools/intl/gen_fixtures.mjs path/to/tzdata-2026.6-py2.py3-none-any.whl
//
// Line format: tools/intl/fixture_io.mjs. Options are written `k=v;k=v` (no value contains `;` or
// `=`; `true`/`false` are booleans, numbers digits). Parts are written `<type letter><length>`
// per part, the length in characters, so the values are slices of the formatted string; letters:
// W weekday, G era, y year, M month, d day, p dayPeriod, h hour, m minute, s second,
// f fractionalSecond, z timeZoneName, L literal. Range parts carry a source suffix: `<`
// startRange, `>` endRange, `=` shared.
//
// V8 turns U+202F (before AM/PM) into a plain space in format(), formatRange(ToParts) and
// toLocale*String, but formatToParts keeps it: the fixtures store the plain-space text and the
// parts are compared after the same replacement.
//
// Files (first field = file kind of the row layout):
//   tz.tsv         zone, offset 2027-01-15T12:00Z, offset 2027-07-15T12:00Z, then `time:before:after` x<=2
//   tz_explicit.tsv  zones with TZif transitions after the table's date: zone, every stored transition
//   dtf.tsv        locale, options, epoch ms, formatted, parts, resolved ("k=v;k=v", Node's order,
//                  (empty = not checked, e.g. ICU's "(month: x)" fallbacks whose literal letters leak into it; without calendar/numberingSystem (gregory/latn) and without timeZone when UTC)
//   dtf_range.tsv  locale, options, ms1, ms2, formatRange, parts (with sources)
//   dtf_err.tsv    locale, options, RangeError|TypeError
//   dtf_loc.tsv    requested locales (comma list), resolvedOptions().locale + hourCycle/hour12 shown
//   tolocale.tsv   kind (date|time|datetime), locale, options, ms, result (default zone UTC)
//   canon.tsv      getCanonicalLocales input, output | !RangeError
//   locale.tsv     tag, options, then `key=value` fields of the Locale object
import { spawnSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { fileText } from "./fixture_io.mjs";
import { miscFixtures } from "./fixtures_misc.mjs";

const OUT = fileURLToPath(new URL("../../crates/embedded-browser-js/src/intl/fixtures/", import.meta.url));
mkdirSync(OUT, { recursive: true });
const written = {};
const put = (name, header, rows) => {
  const t = fileText(header, rows);
  writeFileSync(OUT + name, t);
  written[name] = t.length;
};

// ---- time zones ----
{
  const wheel = process.argv[2];
  if (!wheel) throw new Error("usage: gen_fixtures.mjs <tzdata wheel>");
  const r = spawnSync("python3", ["-I", fileURLToPath(new URL("./tz_oracle.py", import.meta.url)), wheel], { encoding: "utf8", maxBuffer: 1 << 26 });
  if (r.status !== 0) throw new Error(r.stderr);
  put("tz.tsv", "tzdata 2026f via zoneinfo: zone, offset 2027-01-15T12:00Z, 2027-07-15T12:00Z, transitions time:before:after", r.stdout.trim().split(/\r?\n/).map((l) => l.split("\t")));
  const e = spawnSync("python3", ["-I", fileURLToPath(new URL("./tz_oracle.py", import.meta.url)), wheel, "explicit"], { encoding: "utf8", maxBuffer: 1 << 26 });
  if (e.status !== 0) throw new Error(e.stderr);
  put("tz_explicit.tsv", "tzdata 2026f via zoneinfo: zones whose TZif lists transitions after the table's date, then every transition in [GENERATED-1y, GENERATED+15y) as time:before:after", e.stdout.trim().split(/\r?\n/).map((l) => l.split("\t")));
}

// ---- helpers ----
const kv = (o) => Object.entries(o).map(([k, v]) => `${k}=${v}`).join(";");
const LETTER = { weekday: "W", era: "G", year: "y", month: "M", day: "d", dayPeriod: "p", hour: "h", minute: "m", second: "s", fractionalSecond: "f", timeZoneName: "z", literal: "L" };
const SRC = { startRange: "<", endRange: ">", shared: "=" };
const partSpec = (parts) => parts.map((p) => {
  if (!LETTER[p.type]) throw new Error("part type " + p.type);
  return LETTER[p.type] + [...p.value].length + (p.source ? SRC[p.source] : "");
}).join("");
const resolvedSpec = (ro) => Object.entries(ro).filter(([k, v]) => !(k === "calendar" && v === "gregory") && !(k === "numberingSystem" && v === "latn") && !(k === "timeZone" && v === "UTC")).map(([k, v]) => `${k}=${v}`).join(";");
const dtf = (loc, o) => new Intl.DateTimeFormat(loc, { timeZone: "UTC", ...o });
const errName = (f) => { try { f(); return null; } catch (e) { return e.name; } };

const T = (s) => Date.parse(s);
const INSTANTS = [
  T("2027-01-05T15:07:09.123Z"), // Tuesday afternoon
  T("2027-07-15T00:00:00.000Z"), // midnight
  T("2026-12-03T12:00:00.000Z"), // noon
  T("2026-06-09T09:05:03.007Z"), // zero padding
  T("2027-03-14T23:59:59.999Z"),
  T("2027-11-01T03:30:00.000Z"),
];

// ---- option matrix ----
const sets = []; // [options]
const add = (o) => sets.push(o);
for (const ds of [undefined, "full", "long", "medium", "short"]) for (const ts of [undefined, "full", "long", "medium", "short"]) {
  if (ds || ts) add({ ...(ds && { dateStyle: ds }), ...(ts && { timeStyle: ts }) });
}
add({});
for (const weekday of [undefined, "short", "long", "narrow"]) for (const year of [undefined, "numeric", "2-digit"]) for (const month of [undefined, "numeric", "short", "long"]) for (const day of [undefined, "numeric", "2-digit"]) {
  if (!weekday && !year && !month && !day) continue;
  if (weekday === "narrow" && (year || month || day) && !(year === "numeric" && month === "long" && day === "numeric")) continue;
  add({ ...(weekday && { weekday }), ...(year && { year }), ...(month && { month }), ...(day && { day }) });
}
for (const month of ["2-digit", "narrow"]) { add({ month }); add({ month, day: "numeric" }); add({ year: "numeric", month }); add({ year: "numeric", month, day: "2-digit" }); }
for (const era of ["short", "long", "narrow"]) { add({ era }); add({ era, year: "numeric" }); add({ era, year: "numeric", month: "long", day: "numeric" }); add({ era, year: "2-digit", month: "short" }); }
// times
for (const hc of [{}, { hour12: true }, { hour12: false }, { hourCycle: "h11" }, { hourCycle: "h12" }, { hourCycle: "h23" }, { hourCycle: "h24" }]) {
  for (const tf of [{ hour: "numeric" }, { hour: "2-digit" }, { hour: "numeric", minute: "numeric" }, { hour: "2-digit", minute: "2-digit" }, { hour: "numeric", minute: "2-digit", second: "2-digit" }, { hour: "numeric", minute: "numeric", second: "numeric" }, { hour: "2-digit", minute: "2-digit", second: "2-digit" }]) add({ ...hc, ...tf });
}
for (const f of [{ minute: "numeric" }, { minute: "2-digit" }, { second: "numeric" }, { second: "2-digit" }, { minute: "numeric", second: "numeric" }, { minute: "2-digit", second: "2-digit" }, { minute: "numeric", second: "2-digit" }]) add(f);
for (const d of [1, 2, 3]) { add({ fractionalSecondDigits: d }); add({ second: "numeric", fractionalSecondDigits: d }); add({ hour: "numeric", minute: "numeric", second: "numeric", fractionalSecondDigits: d }); }
for (const dp of ["long", "short", "narrow"]) { add({ dayPeriod: dp }); add({ hour: "numeric", dayPeriod: dp }); add({ hour: "numeric", minute: "numeric", dayPeriod: dp }); add({ hour: "numeric", minute: "numeric", hour12: false, dayPeriod: dp }); }
// date + time and weekday + time
for (const month of ["numeric", "short", "long"]) for (const wd of [undefined, "short", "long"]) for (const tf of [{ hour: "numeric" }, { hour: "numeric", minute: "numeric" }, { hour: "numeric", minute: "numeric", second: "numeric" }]) {
  add({ ...(wd && { weekday: wd }), month, day: "numeric", ...tf });
}
for (const tf of [{ hour: "numeric", minute: "numeric" }, { hour: "numeric", minute: "numeric", second: "numeric" }, { hour: "numeric" }]) {
  add({ year: "numeric", month: "short", day: "numeric", ...tf });
  add({ year: "numeric", month: "long", day: "numeric", ...tf });
  add({ year: "numeric", month: "numeric", day: "numeric", ...tf });
  add({ year: "2-digit", month: "2-digit", day: "2-digit", ...tf });
  add({ weekday: "long", year: "numeric", month: "long", day: "numeric", ...tf });
  add({ weekday: "short", ...tf });
  add({ weekday: "long", ...tf });
  add({ month: "long", year: "numeric", ...tf });
  add({ era: "short", year: "numeric", ...tf });
  add({ ...tf, hour12: false, month: "short", day: "numeric" });
}
add({ month: "long", day: "numeric", year: "numeric", hourCycle: "h23", hour: "numeric", minute: "numeric" });
// time zone names
const TZN = ["short", "long", "shortOffset", "longOffset", "shortGeneric", "longGeneric"];
for (const timeZoneName of TZN) {
  add({ timeZoneName });
  add({ hour: "numeric", minute: "numeric", timeZoneName });
  add({ hour: "numeric", timeZoneName });
  add({ year: "numeric", month: "long", day: "numeric", timeZoneName });
  add({ dateStyle: "short", timeZoneName });
  add({ hour: "numeric", minute: "numeric", second: "numeric", hour12: false, timeZoneName });
}
const ZONES = ["UTC", "Europe/Berlin", "America/New_York", "Asia/Kolkata", "+05:30", "-08:00", "Europe/London", "Australia/Sydney", "Asia/Kathmandu", "America/Sao_Paulo", "Asia/Tokyo", "Pacific/Auckland", "Africa/Cairo"];
for (const timeZone of ZONES) {
  for (const timeZoneName of ["short", "long", "shortOffset", "longOffset", "shortGeneric", "longGeneric"]) add({ timeZone, hour: "numeric", minute: "numeric", timeZoneName });
  add({ timeZone, dateStyle: "full", timeStyle: "full" });
  add({ timeZone, dateStyle: "medium", timeStyle: "short" });
  add({ timeZone, year: "numeric", month: "numeric", day: "numeric", hour: "numeric", minute: "numeric", second: "numeric" });
}

// dedupe, then dtf.tsv: every set gets its own rotating instant; time-zone sets get winter and summer.
const key = (o) => JSON.stringify(o);
const seen = new Set();
const uniq = sets.filter((o) => !seen.has(key(o)) && seen.add(key(o)));
const WINTER = INSTANTS[0], SUMMER = T("2027-07-15T10:20:30.456Z");

const rows = [];
const err = [];
const rowsFor = (loc, list, instantsOf) => {
  for (const [i, o] of list.entries()) {
    const e = errName(() => dtf(loc, o));
    if (e) { err.push([loc, kv(o), e]); continue; }
    const f = dtf(loc, o);
    const ro = f.resolvedOptions();
    const tzSet = o.timeZone && o.timeZone !== "UTC";
    for (const ms of instantsOf(i, o)) {
      const parts = f.formatToParts(ms);
      const s = f.format(ms);
      if (parts.map((p) => p.value).join("").replace(/ /g, " ") !== s) { console.log("MISMATCH", loc, kv(o), JSON.stringify(s), JSON.stringify(parts)); continue; }
      rows.push([loc, kv(o), String(ms), s, partSpec(parts), !s.includes("(") && (rows.length % 2 === 0 || o.hourCycle || o.hour12 !== undefined) ? resolvedSpec(ro) : ""]);
    }
  }
};
const rot = (i) => [INSTANTS[i % INSTANTS.length]];
const tzInst = (i, o) => (o.timeZone && o.timeZone !== "UTC" ? [WINTER, SUMMER] : o.timeZoneName ? [WINTER, SUMMER] : rot(i));
rowsFor("en-US", uniq.filter((o, i) => i % 3 !== 2 || o.timeZoneName || o.timeZone), tzInst);
rowsFor("en-GB", uniq.filter((o, i) => i % 2 === 1 || o.timeZoneName || o.timeZone || o.hourCycle), (i, o) => tzInst(i + 3, o));
rowsFor("en", uniq.filter((_, i) => i % 12 === 0), (i, o) => tzInst(i + 1, o));
put("dtf.tsv", "DateTimeFormat: locale, options, ms, format, parts, resolved", rows);

// explicit error cases
const ERRS = [
  { dateStyle: "bogus" }, { timeStyle: "x" }, { dateStyle: "short", hour: "numeric" }, { timeStyle: "short", weekday: "long" },
  { dateStyle: "short", timeZoneName: "short" }, { dateStyle: "short", fractionalSecondDigits: 1 }, { weekday: "x" }, { era: "x" }, { year: "x" },
  { month: "x" }, { day: "x" }, { hour: "x" }, { minute: "x" }, { second: "x" }, { dayPeriod: "x" }, { timeZoneName: "x" },
  { fractionalSecondDigits: 0 }, { fractionalSecondDigits: 4 }, { hourCycle: "h13" }, { timeZone: "Nowhere/Land" }, { timeZone: "+5" }, { timeZone: "" },
  { formatMatcher: "x" }, { localeMatcher: "x" }, { calendar: "x y" }, { numberingSystem: "bad_" }, { hour12: "x", hour: "numeric" },
];
for (const loc of ["en-US", "en-GB"]) for (const o of ERRS) { const e = errName(() => new Intl.DateTimeFormat(loc, o)); if (e) err.push([loc, kv(o), e]); }
put("dtf_err.tsv", "DateTimeFormat constructor errors: locale, options, error name", err);

// ---- locales ----
const LOCALES = [
  "en", "en-US", "en-GB", "en-AU", "en-001", "de", "fr-FR", "es-419", "ja-JP", "zh-Hant-TW", "ar-EG", "xx", "und",
  "en-GB-u-hc-h12", "en-US-u-hc-h23", "en-u-hc-h11", "en-US-u-ca-gregory", "en-u-nu-latn", "en-u-ca-buddhist", "en-u-hc-xx", "en-u-nu-arab",
  "en-u-ca-gregory-hc-h24", "en-GB-u-hc-h24-nu-latn", "de-DE-u-hc-h12", "en-x-private", "x-private",
];
{
  const r = [];
  for (const l of LOCALES) for (const o of [{}, { hour: "numeric" }, { hour: "numeric", hour12: true }, { hourCycle: "h23", hour: "numeric" }]) {
    if (!/^(en|x)/.test(l) && Object.keys(o).length > 1) continue;
    const e = errName(() => dtf(l, o));
    if (e) { r.push([l, kv(o), "!" + e]); continue; }
    const f = dtf(l, o);
    const ro = f.resolvedOptions();
    r.push([l, kv(o), ro.locale, ro.hourCycle ?? "", ro.hour12 === undefined ? "" : String(ro.hour12), ro.calendar, ro.numberingSystem, f.format(INSTANTS[0])]);
  }
  put("dtf_loc.tsv", "DateTimeFormat locale negotiation: requested locale, options, resolved locale, hourCycle, hour12, calendar, numberingSystem, format(i0)", r);
}

// ---- formatRange ----
{
  const PAIRS = [
    [T("2027-01-05T15:07:09.123Z"), T("2027-01-05T15:07:09.123Z")],
    [T("2027-01-05T09:00:00Z"), T("2027-01-05T15:30:00Z")],
    [T("2027-01-05T09:00:00Z"), T("2027-01-05T10:45:00Z")],
    [T("2027-01-05T09:00:00Z"), T("2027-01-05T09:20:00Z")],
    [T("2027-01-05T11:00:00Z"), T("2027-01-05T13:00:00Z")],
    [T("2027-01-05T09:00:00Z"), T("2027-01-09T15:00:00Z")],
    [T("2027-01-05T09:00:00Z"), T("2027-03-20T15:00:00Z")],
    [T("2026-12-28T09:00:00Z"), T("2027-01-03T15:00:00Z")],
    [T("2027-01-05T09:00:00Z"), T("2031-06-05T09:00:00Z")],
    [T("2027-01-05T09:00:00.100Z"), T("2027-01-05T09:00:00.600Z")],
    [T("2027-01-05T23:59:30Z"), T("2027-01-06T00:00:30Z")],
  ];
  const RS = [
    {}, { dateStyle: "short" }, { dateStyle: "medium" }, { dateStyle: "long" }, { dateStyle: "full" },
    { timeStyle: "short" }, { timeStyle: "medium" }, { dateStyle: "short", timeStyle: "short" }, { dateStyle: "medium", timeStyle: "short" }, { dateStyle: "long", timeStyle: "short" }, { dateStyle: "full", timeStyle: "full" },
    { year: "numeric", month: "numeric", day: "numeric" }, { year: "numeric", month: "short", day: "numeric" }, { year: "numeric", month: "long", day: "numeric" },
    { month: "short", day: "numeric" }, { month: "long", day: "numeric" }, { month: "long" }, { month: "short" }, { year: "numeric", month: "long" }, { year: "numeric", month: "short" }, { year: "numeric" }, { day: "numeric" },
    { month: "numeric", day: "numeric" }, { weekday: "long", month: "long", day: "numeric" }, { weekday: "short", month: "short", day: "numeric", year: "numeric" }, { weekday: "long" },
    { hour: "numeric" }, { hour: "numeric", minute: "numeric" }, { hour: "numeric", minute: "numeric", second: "numeric" }, { hour: "numeric", minute: "numeric", hour12: false }, { hour: "numeric", hourCycle: "h23" }, { minute: "numeric", second: "numeric" },
    { hour: "numeric", minute: "numeric", timeZoneName: "short" }, { hour: "numeric", minute: "numeric", timeZone: "America/New_York", timeZoneName: "short" },
    { month: "short", day: "numeric", hour: "numeric", minute: "numeric" }, { year: "numeric", month: "numeric", day: "numeric", hour: "numeric", minute: "numeric" },
    { year: "numeric", month: "long", day: "numeric", hour: "numeric", minute: "numeric" }, { weekday: "short", hour: "numeric", minute: "numeric" }, { dayPeriod: "long", hour: "numeric" },
    { hour: "numeric", minute: "numeric", second: "numeric", fractionalSecondDigits: 3 }, { era: "short", year: "numeric", month: "short", day: "numeric" },
  ];
  const r = [];
  for (const loc of ["en-US", "en-GB"]) for (const [oi, o] of RS.entries()) for (const [pi, [a, b]] of PAIRS.entries()) {
    if ((oi + pi + (loc === "en-GB" ? 1 : 0)) % 2) continue;
    const f = dtf(loc, o);
    const parts = f.formatRangeToParts(a, b);
    const s = f.formatRange(a, b);
    if (parts.map((p) => p.value).join("").replace(/ /g, " ") !== s) throw new Error("range parts != range " + s);
    r.push([loc, kv(o), String(a), String(b), s, partSpec(parts)]);
  }
  put("dtf_range.tsv", "DateTimeFormat formatRange: locale, options, ms1, ms2, text, parts", r);
}

// ---- toLocale*String ----
{
  const OPTS = [{}, { hour12: false }, { month: "long" }, { year: "numeric", month: "short", day: "numeric" }, { weekday: "long" }, { hour: "numeric", minute: "numeric" }, { dateStyle: "medium" }, { timeStyle: "short" }, { dateStyle: "short", timeStyle: "short" }, { timeZone: "America/New_York" }, { timeZone: "Europe/Berlin", timeZoneName: "short" }, { hour: "2-digit", minute: "2-digit", hourCycle: "h23" }, { second: "numeric" }, { year: "numeric" }, { dayPeriod: "long" }];
  const r = [];
  for (const loc of ["en-US", "en-GB", "en"]) for (const [i, o] of OPTS.entries()) for (const kind of ["date", "time", "datetime"]) {
    const d = new Date(INSTANTS[i % INSTANTS.length]);
    const oo = { timeZone: "UTC", ...o };
    const fn = { date: "toLocaleDateString", time: "toLocaleTimeString", datetime: "toLocaleString" }[kind];
    let res;
    try { res = d[fn](loc, oo); } catch (e) { res = "!" + e.name; }
    r.push([kind, loc, kv(o), String(d.getTime()), res]);
  }
  put("tolocale.tsv", "toLocale{Date,Time,}String: kind, locale, options (timeZone defaults to UTC), ms, result", r);
}

// ---- getCanonicalLocales ----
{
  const IN = [
    "en", "EN-us", "en-gb", "en-Latn-US", "EN-LATN-us", "zh-hant-tw", "sr-latn-rs", "en-US-POSIX", "en-us-posix", "en-posix-US", "de-1996", "de-DE-1996",
    "en-u-kn", "en-u-kn-true", "en-u-kn-yes", "en-u-kn-false", "en-u-kb-yes", "en-u-kc-yes", "en-u-kh-yes", "en-u-kk-yes", "en-u-aa-yes", "en-u-aa-true", "en-u-ca-gregorian", "en-u-ca-gregory", "en-U-CA-GREGORY",
    "en-u-nu-latn-ca-gregory", "en-u-ca-gregory-nu-latn", "en-u-attr-ca-gregory", "en-u-hc-h12-ca-gregory", "en-u-co-phonebk-kn", "en-t-hi", "en-a-bbb-u-ccc", "en-z-foo-a-bar", "en-u-xx-yy-aa-bb",
    "und", "und-x-private", "x-private", "en-x-private", "en-x-a-b", "en-US-x-twain",
    "iw", "in", "ji", "jw", "mo", "tl", "no", "sh", "sh-yu", "he", "id", "yi", "jv", "ro", "fil", "nb", "UK", "en-UK", "en-GB-oed", "i-klingon", "art-lojban",
    "", "e", "en_US", "en-", "-en", "en--US", "en-u", "en-u-", "en-x", "en-u-kn-", "en-abcdefghi", "123", "en-US-US", "en-Latn-Latn", "en-a-b", "en-u-ca-gregory-u-nu-latn", "en-u-ca-gregory-ca-buddhist", "en-US-1abc-1abc", "en-1abc-1abc", "en-latn-us-u-kn", "EN-GB-U-HC-H12", "es-419", "en-001", "zh-yue", "zh-cmn-hans", "az-latn-az", "ca-valencia", "ab-cd-ef-gh",
    "aaa", "aaaa", "aaaaa", "aaaaaaaa", "aaaaaaaaa", "en-aaa-bbb-ccc-ddd", "en-a1", "en-1", "en-12", "en-123", "en-1234", "en-US-u-ca", "en-u-ca-gregory-", "en-cu-xx",
  ];
  const r = [];
  for (const t of IN) {
    try { r.push([t, Intl.getCanonicalLocales(t).join(",")]); } catch (e) { r.push([t, "!" + e.name]); }
  }
  put("canon.tsv", "Intl.getCanonicalLocales: input, output (or !RangeError)", r);
}

// ---- Intl.Locale ----
{
  const TAGS = ["en", "en-US", "en-GB", "en-DE", "en-001", "en-AU", "de", "de-DE", "fr", "fr-CA", "es-419", "ar", "ar-SA", "he", "fa-IR", "ur", "zh", "zh-TW", "zh-Hant", "ja", "ko-KR", "ru", "hi", "th", "und", "und-DE", "und-Arab", "und-Hant", "zz", "sr", "sr-Latn", "pt-PT", "uz", "en-u-hc-h12", "en-US-u-ca-gregory-co-eor-kn", "en-Latn-US-u-nu-latn-hc-h23", "en-GB-posix", "en-x-foo", "yi", "dv", "ckb", "sd-Arab", "ps", "ug", "syr", "it", "nl-BE", "sv-FI", "pl", "tr", "ro-MD", "ms-Arab"];
  const OPTS = [{}, { region: "DE" }, { language: "fr", script: "Latn" }, { calendar: "gregory", hourCycle: "h12", numeric: "true", caseFirst: "upper" }, { collation: "eor", numberingSystem: "latn", firstDayOfWeek: "mon" }, { hourCycle: "h23" }];
  const r = [];
  for (const [i, t] of TAGS.entries()) for (const [j, o] of OPTS.entries()) {
    if (j > 0 && (i + j) % 6 !== 0) continue;
    const row = [t, kv(o)];
    let l;
    try {
      const oo = { ...o };
      if ("numeric" in oo) oo.numeric = true;
      l = new Intl.Locale(t, oo);
    } catch (e) { row.push("!" + e.name); r.push(row); continue; }
    const add = (k, v) => { if (v !== undefined) row.push(`${k}=${Array.isArray(v) ? v.join(",") : v}`); };
    add("toString", l.toString()); add("baseName", l.baseName); add("language", l.language); add("script", l.script); add("region", l.region);
    add("calendar", l.calendar); add("collation", l.collation); add("hourCycle", l.hourCycle); add("caseFirst", l.caseFirst); add("numeric", l.numeric);
    add("numberingSystem", l.numberingSystem); add("firstDayOfWeek", l.firstDayOfWeek);
    add("maximize", l.maximize().toString()); add("minimize", l.minimize().toString());
    add("calendars", l.getCalendars()); add("collations", l.getCollations()); add("hourCycles", l.getHourCycles()); add("numberingSystems", l.getNumberingSystems());
    if (["en-US", "en-GB", "en-DE", "de-DE", "und-DE", "ar-SA"].includes(t) && j === 0) add("timeZones", l.getTimeZones()); add("direction", l.getTextInfo().direction);
    const w = l.getWeekInfo(); add("firstDay", w.firstDay); add("weekend", w.weekend);
    add("variants", l.variants);
    r.push(row);
  }
  put("locale.tsv", "Intl.Locale: tag, options, then key=value fields (absent = undefined) or !error", r);
}

// ---- the other constructors' fixtures ----
for (const [name, rs] of Object.entries(miscFixtures())) put(name, `Node Intl ${process.versions.icu}/CLDR ${process.versions.cldr}`, rs);

const total = Object.values(written).reduce((a, b) => a + b, 0);
console.log(written, "total", total);
