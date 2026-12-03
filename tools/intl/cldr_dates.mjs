// The tables of data.rs that DateTimeFormat and Locale need, read from Node's ICU (see gen_cldr.mjs).
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const TZ_BIN = fileURLToPath(new URL("../../crates/embedded-browser-js/src/intl/tz.bin", import.meta.url));
const LOCS = ["en-US", "en-GB"];
const NONE = 0xffff;

/** The zone names of tz.bin in table order (format: gen_tz.py). */
export function tzNames() {
  const b = readFileSync(TZ_BIN);
  const n = b.readUInt16LE(5), r = b.readUInt16LE(7), c = b.readUInt16LE(9);
  const rules = 11 + 5 * n + 4 * c;
  const nameBase = b.readUInt32LE(rules + 3 * r);
  const out = [];
  for (let i = 0; i < n; i++) {
    const p = 11 + 5 * i;
    out.push(b.toString("utf8", nameBase + b.readUInt16LE(p), nameBase + b.readUInt16LE(p) + b[p + 2]));
  }
  return out;
}

const rsStr = (s) => '"' + [...s].map((c) => (c.charCodeAt(0) > 126 || c.charCodeAt(0) < 32 ? `\\u{${c.codePointAt(0).toString(16)}}` : c === '"' || c === "\\" ? "\\" + c : c)).join("") + '"';
const arr = (xs) => "[" + xs.join(", ") + "]";

function monthsEtc() {
  const out = [];
  const names = (loc, opts, dates, type) =>
    dates.map((d) => new Intl.DateTimeFormat(loc, { timeZone: "UTC", ...opts }).formatToParts(d).find((p) => p.type === type).value);
  const months = [...Array(12)].map((_, m) => Date.UTC(2027, m, 15));
  const days = [...Array(7)].map((_, d) => Date.UTC(2027, 0, 3 + d)); // 2027-01-03 is a Sunday
  const table = (name, dates, opts, type) => {
    const rows = LOCS.map((l) => arr(names(l, opts, dates, type).map(rsStr)));
    out.push(`pub(crate) static ${name}: [[&str; ${dates.length}]; 2] = [${rows.join(", ")}];`);
  };
  out.push("/// Month names by locale (0 = en, 1 = en-GB) and month (0 = January).");
  table("MONTH_LONG", months, { month: "long" }, "month");
  table("MONTH_SHORT", months, { month: "short" }, "month");
  table("MONTH_NARROW", months, { month: "narrow" }, "month");
  out.push("/// Weekday names by locale and weekday (0 = Sunday).");
  table("WEEKDAY_LONG", days, { weekday: "long" }, "weekday");
  table("WEEKDAY_SHORT", days, { weekday: "short" }, "weekday");
  table("WEEKDAY_NARROW", days, { weekday: "narrow" }, "weekday");
  const eras = [Date.UTC(2027, 0, 1), Date.UTC(-100, 0, 1)];
  out.push("/// Era names by locale and era (0 = AD, 1 = BC).");
  table("ERA_LONG", eras, { era: "long" }, "era");
  table("ERA_SHORT", eras, { era: "short" }, "era");
  table("ERA_NARROW", eras, { era: "narrow" }, "era");
  // am/pm markers: from the 12-hour pattern.
  const ampm = LOCS.map((l) =>
    arr([5, 15].map((h) => rsStr(new Intl.DateTimeFormat(l, { timeZone: "UTC", hour: "numeric", hour12: true }).formatToParts(Date.UTC(2027, 0, 5, h)).find((p) => p.type === "dayPeriod").value))),
  );
  out.push("/// am/pm markers by locale.", `pub(crate) static AM_PM: [[&str; 2]; 2] = [${ampm.join(", ")}];`);
  // Flexible day periods (`dayPeriod` option) by locale, style and hour (the minute does not matter).
  const dp = LOCS.map((l) =>
    arr(["long", "short", "narrow"].map((st) => {
      const f = new Intl.DateTimeFormat(l, { timeZone: "UTC", dayPeriod: st });
      return arr([...Array(24)].map((_, h) => {
        const a = f.format(Date.UTC(2027, 0, 5, h, 0)), b = f.format(Date.UTC(2027, 0, 5, h, 59));
        if (a !== b) throw new Error(`dayPeriod depends on the minute at ${h}`);
        return rsStr(a);
      }));
    })),
  );
  out.push("/// `dayPeriod` strings by locale, style (long, short, narrow) and hour.", `pub(crate) static DAY_PERIOD: [[[&str; 24]; 3]; 2] = [${dp.join(", ")}];`);
  return out.join("\n");
}

const OFFSET_FORM = /^GMT[+-]\d{1,2}(:\d{2})?$/;

function zoneNames(names) {
  const strs = [""];
  const sidx = new Map([["", 0]]);
  const intern = (s) => {
    if (!sidx.has(s)) { sidx.set(s, strs.length); strs.push(s); }
    return sidx.get(s);
  };
  const kinds = ["short", "long", "shortGeneric", "longGeneric"];
  const tuples = [], tupleIdx = new Map(), perZone = [], canon = [];
  const setOf = (t) => { const k = t.join(","); if (!tupleIdx.has(k)) { tupleIdx.set(k, tuples.length); tuples.push(t); } return tupleIdx.get(k); };
  const nameIdx = new Map(names.map((n, i) => [n.toLowerCase(), i]));
  const instants = [...Array(24)].map((_, i) => Date.UTC(2026, 0, 1) + i * 15.2 * 86400000);
  for (const [zi, z] of names.entries()) {
    let tuple = new Array(16).fill(NONE);
    try {
      const resolved = new Intl.DateTimeFormat("en", { timeZone: z }).resolvedOptions().timeZone;
      if (resolved.toLowerCase() !== z.toLowerCase() && nameIdx.has(resolved.toLowerCase())) canon.push([zi, nameIdx.get(resolved.toLowerCase())]);
      const off = (t) => {
        const s = new Intl.DateTimeFormat("en", { timeZone: z, timeZoneName: "longOffset" }).formatToParts(t).find((p) => p.type === "timeZoneName").value;
        const m = /^GMT(?:([+-])(\d\d):(\d\d))?$/.exec(s);
        return m[1] ? (m[1] === "-" ? -1 : 1) * (m[2] * 60 + +m[3]) : 0;
      };
      const offs = instants.map(off);
      const std = instants[offs.indexOf(Math.min(...offs))], dst = instants[offs.indexOf(Math.max(...offs))];
      LOCS.forEach((loc, li) => [std, dst].forEach((t, pi) => kinds.forEach((k, ki) => {
        const v = new Intl.DateTimeFormat(loc, { timeZone: z, timeZoneName: k }).formatToParts(t).find((p) => p.type === "timeZoneName").value;
        tuple[li * 8 + pi * 4 + ki] = OFFSET_FORM.test(v) ? NONE : intern(v);
      })));
    } catch (e) {
      // unknown to Node's tzdata: offset forms only
    }
    perZone.push([setOf(tuple.slice(0, 8)), setOf(tuple.slice(8))]);
  }
  let blob = "", offs = [];
  let bytes = 0;
  for (const s of strs) { offs.push(bytes); blob += s; bytes += Buffer.byteLength(s); }
  offs.push(bytes);
  const lines = [
    "/// tz.bin zones Node's ICU maps to another identifier (links to its canonical name):",
    "/// (zone index, canonical zone index), sorted by the first.",
    `pub(crate) static TZ_CANON: [(u16, u16); ${canon.length}] = ${arr(canon.map(([a, b]) => `(${a}, ${b})`))};`,
    "/// Time-zone name strings: `TZ_STR_BLOB[TZ_STR_OFFS[i]..TZ_STR_OFFS[i + 1]]` (index 0 is empty).",
    `pub(crate) static TZ_STR_BLOB: &str = ${rsStr(blob)};`,
    `pub(crate) static TZ_STR_OFFS: [u16; ${offs.length}] = ${arr(offs)};`,
    "/// Name sets: index = (0 standard, 1 daylight) * 4 + kind (short, long, shortGeneric, longGeneric);",
    `/// 0xFFFF = Node shows an offset form (GMT+1), which the formatter computes.`,
    `pub(crate) static TZ_NAME_SETS: [[u16; 8]; ${tuples.length}] = ${arr(tuples.map((t) => arr(t)))};`,
    "/// Per zone of tz.bin (table order): its name set for en and for en-GB.",
    `pub(crate) static TZ_NAMES_OF: [[u16; 2]; ${perZone.length}] = ${arr(perZone.map((p) => arr(p)))};`,
  ];
  return { text: lines.join("\n"), stats: { strings: strs.length, blob: blob.length, sets: tuples.length, canon: canon.length } };
}

// ---- locale data ----

const byteLit = (s, n) => `*b"${s}${"\\0".repeat(n - s.length)}"`;

function localeData() {
  const L = (t) => { try { return new Intl.Locale(t).maximize(); } catch { return null; } };
  const letters = "abcdefghijklmnopqrstuvwxyz";
  const langs = new Map();
  const dnl = new Intl.DisplayNames("en", { type: "language" });
  const named = (l) => { try { return dnl.of(l) !== l; } catch { return false; } };
  const consider = (l) => {
    if (l.length === 3 && !named(l)) return;
    const m = L(l);
    if (m && m.language === l && (m.script || m.region)) langs.set(l, [m.script ?? "", m.region ?? ""]);
  };
  for (const a of letters) for (const b of letters) consider(a + b);
  for (const a of letters) for (const b of letters) for (const c of letters) consider(a + b + c);
  const langList = [...langs.keys()].sort();
  const regions = [];
  const dnr = new Intl.DisplayNames("en", { type: "region" });
  const namedRegion = (r) => { try { return dnr.of(r) !== r; } catch { return false; } };
  for (const a of letters.toUpperCase()) for (const b of letters.toUpperCase()) if (namedRegion(a + b)) regions.push(a + b);
  for (let i = 1; i < 1000; i++) if (namedRegion(String(i).padStart(3, "0"))) regions.push(String(i).padStart(3, "0"));
  const scripts = new Set([...langs.values()].map((v) => v[0]).filter(Boolean));
  const regionRows = [];
  for (const r of regions) {
    const m = L("und-" + r);
    if (m && m.language !== "und") { regionRows.push([r, m.language, m.script ?? ""]); if (m.script) scripts.add(m.script); }
  }
  const scriptRows = [];
  for (const s of [...scripts].sort()) { const m = L("und-" + s); if (m && m.language !== "und") scriptRows.push([s, m.language, m.region ?? ""]); }
  // exceptions: lang+region with another script than the language's, lang+script with another region.
  const langRegion = [], langScript = [];
  const regionSet = regions.filter((r) => /^[A-Z]/.test(r)).filter((r) => regionRows.some((x) => x[0] === r) || ["US", "GB"].includes(r));
  for (const l of langList) {
    const [ds, dr] = langs.get(l);
    for (const r of regionSet) { const m = L(`${l}-${r}`); if (m && m.script && m.script !== ds) langRegion.push([l, r, m.script]); }
    for (const s of scripts) { const m = L(`${l}-${s}`); if (m && m.region && m.region !== dr) langScript.push([l, s, m.region]); }
  }
  const out = [];
  const tuple3 = (a, an, b, bn, c, cn) => `(${byteLit(a, an)}, ${byteLit(b, bn)}, ${byteLit(c, cn)})`;
  out.push(
    "/// Likely subtags (maximize): language -> (script, region). Fixed-width, NUL padded.",
    `pub(crate) static LIKELY_LANG: [([u8; 3], [u8; 4], [u8; 3]); ${langList.length}] = ${arr(langList.map((l) => tuple3(l, 3, langs.get(l)[0], 4, langs.get(l)[1], 3)))};`,
    "/// Likely subtags of `und-<region>`: region -> (language, script).",
    `pub(crate) static LIKELY_REGION: [([u8; 3], [u8; 3], [u8; 4]); ${regionRows.length}] = ${arr(regionRows.map(([r, l, s]) => tuple3(r, 3, l, 3, s, 4)))};`,
    "/// Likely subtags of `und-<script>`: script -> (language, region).",
    `pub(crate) static LIKELY_SCRIPT: [([u8; 4], [u8; 3], [u8; 3]); ${scriptRows.length}] = ${arr(scriptRows.map(([s, l, r]) => tuple3(s, 4, l, 3, r, 3)))};`,
    "/// language + region whose script is not the language's likely one: (language, region, script).",
    `pub(crate) static LIKELY_LANG_REGION: [([u8; 3], [u8; 3], [u8; 4]); ${langRegion.length}] = ${arr(langRegion.map(([l, r, s]) => tuple3(l, 3, r, 3, s, 4)))};`,
    "/// language + script whose region is not the language's likely one: (language, script, region).",
    `pub(crate) static LIKELY_LANG_SCRIPT: [([u8; 3], [u8; 4], [u8; 3]); ${langScript.length}] = ${arr(langScript.map(([l, s, r]) => tuple3(l, 3, s, 4, r, 3)))};`,
  );
  // Week info and hour cycles by region (English locale), only where they differ from the world default.
  const wk = (r) => { const w = new Intl.Locale("en-" + r).getWeekInfo(); return `${w.firstDay},${w.weekend.join("")}`; };
  const hc = (r) => new Intl.Locale("en-" + r).getHourCycles().join(",");
  const alpha = regions.filter((r) => L("und-" + r)?.language !== "und" || /^\d/.test(r));
  const world = { wk: wk("ZZ"), hc: hc("ZZ") };
  const wkRows = alpha.filter((r) => wk(r) !== world.wk).map((r) => [r, wk(r)]);
  const hcRows = alpha.filter((r) => hc(r) !== world.hc).map((r) => [r, hc(r)]);
  const wkSets = [...new Set(wkRows.map((x) => x[1]).concat([world.wk]))];
  const hcSets = [...new Set(hcRows.map((x) => x[1]).concat([world.hc]))];
  const parseWk = (s) => { const [f, w] = s.split(","); return `(${f}, ${w[0]}, ${w[w.length - 1]})`; };
  out.push(
    "/// Week info sets: (first day 1 = Monday .. 7 = Sunday, weekend first day, weekend last day).",
    `pub(crate) static WEEK_SETS: [(u8, u8, u8); ${wkSets.length}] = ${arr(wkSets.map(parseWk))};`,
    `/// The set of a region without an entry in WEEK_REGION.`,
    `pub(crate) const WEEK_DEFAULT: usize = ${wkSets.indexOf(world.wk)};`,
    `pub(crate) static WEEK_REGION: [([u8; 3], u8); ${wkRows.length}] = ${arr(wkRows.map(([r, s]) => `(*b"${r.padEnd(3, "\0")}", ${wkSets.indexOf(s)})`))};`,
    "/// Hour cycle preference lists (getHourCycles) by set.",
    `pub(crate) static HOUR_CYCLE_SETS: [&[&str]; ${hcSets.length}] = ${arr(hcSets.map((s) => "&" + arr(s.split(",").map(rsStr))))};`,
    `pub(crate) const HOUR_CYCLE_DEFAULT: usize = ${hcSets.indexOf(world.hc)};`,
    `pub(crate) static HOUR_CYCLE_REGION: [([u8; 3], u8); ${hcRows.length}] = ${arr(hcRows.map(([r, s]) => `(*b"${r.padEnd(3, "\0")}", ${hcSets.indexOf(s)})`))};`,
  );
  return { text: out.join("\n"), stats: { langs: langList.length, regions: regionRows.length, scripts: scriptRows.length, langRegion: langRegion.length, langScript: langScript.length, week: wkRows.length, hc: hcRows.length } };
}

/** Date patterns per locale and field set (index: see intl/date.rs `date_key`), read off Node's parts for
 * 2031-09-05: E weekday, G era, y year, M month, d day (doubled for two digits), the rest literal, quoted
 * when it holds letters (ICU's "(month: x)" fallbacks). */
function datePatterns() {
  const MONTH = [null, "numeric", "2-digit", "short", "long", "narrow"], WD = [null, "short", "long", "narrow"];
  const when = Date.UTC(2031, 8, 5);
  const per = LOCS.map((loc) => {
    const row = [];
    for (let era = 0; era < 2; era++) for (let year = 0; year < 3; year++) for (let month = 0; month < 6; month++) for (let day = 0; day < 3; day++) for (let wd = 0; wd < 4; wd++) {
      if (!(year || month || day || wd)) { row.push(""); continue; }
      const o = { timeZone: "UTC" };
      if (wd) o.weekday = WD[wd];
      if (era) o.era = "short";
      if (year) o.year = year === 1 ? "numeric" : "2-digit";
      if (month) o.month = MONTH[month];
      if (day) o.day = day === 1 ? "numeric" : "2-digit";
      let pat = "";
      for (const p of new Intl.DateTimeFormat(loc, o).formatToParts(when)) {
        if (p.type === "literal") pat += /[A-Za-z']/.test(p.value) ? "'" + p.value.replace(/'/g, "''") + "'" : p.value;
        else if (p.type === "weekday") pat += "E";
        else if (p.type === "era") pat += "G";
        else if (p.type === "year") pat += p.value.length === 2 ? "yy" : "y";
        else if (p.type === "month") pat += month <= 2 ? (p.value.length === 2 ? "MM" : "M") : "M";
        else if (p.type === "day") pat += p.value.length === 2 ? "dd" : "d";
        else throw new Error("part " + p.type);
      }
      row.push(pat);
    }
    return row;
  });
  return [
    "/// Date patterns by locale and field set (see intl/date.rs `date_key`): E weekday, G era, y year, M month, d day;",
    "/// MM, dd, yy are two digits, 'quoted' text is literal, everything else is literal too. Empty = no such field set.",
    `pub(crate) static DATE_PATTERNS: [[&str; 432]; 2] = ${arr(per.map((r) => arr(r.map(rsStr))))};`,
  ].join(String.fromCharCode(10));
}

export function dateData() {
  const names = tzNames();
  const tz = zoneNames(names);
  const loc = localeData();
  return { text: [monthsEtc(), datePatterns(), tz.text, loc.text].join("\n\n"), stats: { tz: tz.stats, locale: loc.stats } };
}
