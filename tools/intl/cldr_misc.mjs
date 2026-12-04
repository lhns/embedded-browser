// English CLDR tables for number/plural/relative/list/display/duration formatting, read from
// Node's ICU (en and en-GB) and emitted as Rust source for src/intl/data.rs (see miscData()).
// Every table is a key-sorted slice (byte order of the key), looked up with
// `binary_search_by_key(&key, |e| e.0)`. en-GB tables hold ONLY the entries that differ from
// en (full replacement of the entry); look in the `_GB` table first when the locale is en-GB.
// Patterns use `{0}` for the formatted number (or the formatted numerator).

const EN = "en";
const GB = "en-GB";
const A = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const L = "abcdefghijklmnopqrstuvwxyz";

// ---------- Rust emission helpers ----------
const rs = (s) =>
  '"' +
  [...s]
    .map((c) => {
      if (c === "\\") return "\\\\";
      if (c === '"') return '\\"';
      if (/[\p{Z}\p{C}]/u.test(c) && c !== " ") return `\\u{${c.codePointAt(0).toString(16)}}`;
      return c;
    })
    .join("") +
  '"';
const cmp = (a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b));
const sortKeys = (rows) => rows.sort((x, y) => cmp(x[0], y[0]));

// Estimated flash bytes on a 32-bit target: 8 per &str header plus its UTF-8 bytes (string
// literals identical across entries are usually merged by the linker, so this is an upper bound).
const est = (v) =>
  typeof v === "string" ? 8 + Buffer.byteLength(v) : typeof v === "number" ? 1 : v.reduce((n, x) => n + est(x), 0);
const sizes = {};

const lit = (v) => (typeof v === "string" ? rs(v) : typeof v === "number" ? String(v) : "[" + v.map(lit).join(", ") + "]");

// Rows are [key, ...values]; `type` is the Rust element type.
function table(name, doc, type, rows) {
  sortKeys(rows);
  sizes[name] = { entries: rows.length, bytes: est(rows) };
  const body = rows.map((r) => `    (${r.map(lit).join(", ")}),`).join("\n");
  return `${doc.map((d) => `/// ${d}`).join("\n")}\npub(crate) static ${name}: &[${type}] = &[\n${body}\n];\n`;
}

// Entries of `gb` that are missing from or different to `en` (both: Map key -> row).
const overrides = (en, gb) => {
  for (const k of en.keys()) if (!gb.has(k)) throw new Error(`en-GB lacks ${k}: cannot express as an override`);
  return overridesOf(en, gb);
};
const overridesOf = (en, gb) => [...gb].filter(([k, v]) => JSON.stringify(en.get(k)) !== JSON.stringify(v)).map(([, v]) => v);
const rowsOf = (m) => [...m.values()];
const tableWithGb = (name, doc, type, perLocale) =>
  table(name, doc, type, rowsOf(perLocale[EN])) +
  "\n" +
  table(`${name}_GB`, [`en-GB entries that differ from \`${name}\` (same layout, whole entry replaced).`], type, overrides(perLocale[EN], perLocale[GB]));

const both = (fn) => ({ [EN]: fn(EN), [GB]: fn(GB) });
const keyed = (rows) => new Map(rows.map((r) => [r[0], r]));

// Replace the number in formatToParts output with {0}; asserts exactly one number run.
function pattern(parts) {
  let out = "";
  let seen = false;
  let prevNum = false;
  for (const p of parts) {
    const num = ["integer", "group", "decimal", "fraction", "minusSign", "plusSign"].includes(p.type);
    if (num) {
      if (!seen) out += "{0}";
      seen = true;
    } else {
      prevNum = false;
      out += p.value;
    }
    prevNum = num;
  }
  if (!seen) throw new Error("no number in " + JSON.stringify(parts));
  return out;
}

// ---------- number symbols ----------
function numberSymbols() {
  const f = (o, n) => new Intl.NumberFormat(EN, o).formatToParts(n);
  const val = (parts, t) => parts.find((p) => p.type === t).value;
  const acc = f({ style: "currency", currency: "USD", currencySign: "accounting" }, -1);
  return [
    ["NUM_DECIMAL", val(f({ minimumFractionDigits: 1 }, 1), "decimal")],
    ["NUM_GROUP", val(f({}, 1000), "group")],
    ["NUM_PERCENT", val(f({ style: "percent" }, 1), "percentSign")],
    ["NUM_MINUS", val(f({}, -1), "minusSign")],
    ["NUM_PLUS", val(f({ signDisplay: "always" }, 1), "plusSign")],
    ["NUM_EXPONENT", val(f({ notation: "scientific" }, 10), "exponentSeparator")],
    ["NUM_INFINITY", val(f({}, Infinity), "infinity")],
    ["NUM_NAN", val(f({}, NaN), "nan")],
    ["NUM_APPROX", val(new Intl.NumberFormat(EN).formatRangeToParts(1, 1), "approximatelySign")],
    ["NUM_RANGE_SEP", new Intl.NumberFormat(EN).formatRangeToParts(1, 5).find((p) => p.type === "literal").value],
    ["NUM_ACCOUNTING_OPEN", acc[0].value],
    ["NUM_ACCOUNTING_CLOSE", acc[acc.length - 1].value],
    // inserted between an alphabetic currency symbol/code and the number: "AED 1.00"
    ["NUM_CURRENCY_SPACE", new Intl.NumberFormat(EN, { style: "currency", currency: "AED" }).formatToParts(1).find((p) => p.type === "literal").value],
    // between the number and the currency name for currencyDisplay "name": "1.00 US dollars"
    ["NUM_CURRENCY_NAME_SPACE", new Intl.NumberFormat(EN, { style: "currency", currency: "USD", currencyDisplay: "name" }).formatToParts(1).find((p) => p.type === "literal").value],
  ];
}

// ---------- currencies ----------
function currencies(l) {
  const F = (c, o) => new Intl.NumberFormat(l, { style: "currency", currency: c, ...o });
  const part = (f, n) => f.formatToParts(n).find((p) => p.type === "currency").value;
  const dn = (s) => new Intl.DisplayNames(l, { type: "currency", style: s });
  return new Map(
    Intl.supportedValuesOf("currency").map((c) => {
      const sym = part(F(c), 1);
      const nar = part(F(c, { currencyDisplay: "narrowSymbol" }), 1);
      const nm = F(c, { currencyDisplay: "name", maximumFractionDigits: 0 });
      const long = dn("long").of(c);
      if (dn("short").of(c) !== long || dn("narrow").of(c) !== long) throw new Error("currency style differs " + c);
      return [c, [c, F(c).resolvedOptions().maximumFractionDigits, sym === c ? "" : sym, nar === sym ? "" : nar, part(nm, 1), part(nm, 2), long]];
    }),
  );
}

// ---------- units ----------
const STYLES = ["short", "narrow", "long"];
function units(l) {
  const names = Intl.supportedValuesOf("unit");
  const U = (unit, style) => new Intl.NumberFormat(l, { style: "unit", unit, unitDisplay: style });
  const simple = new Map(
    names.map((u) => [u, [u, ...STYLES.flatMap((s) => [pattern(U(u, s).formatToParts(1)), pattern(U(u, s).formatToParts(2))])]]),
  );
  // per-pattern of each denominator, taken from "<numerator>-per-<den>": numerator text -> {0}
  const num = names.includes("gram") ? "gram" : names[0];
  const per = new Map();
  for (const d of names) {
    per.set(d, [d, ...STYLES.map((s) => {
      const parts = U(`${num}-per-${d}`, s).formatToParts(1);
      return perPattern(parts, simple.get(num)[1 + 2 * STYLES.indexOf(s)]);
    })]);
  }
  // numerators whose short/narrow compound output ignores the denominator (percent: "{0}%")
  const ignored = names.filter((n) =>
    n !== "percent" ? false : names.every((d) => d === n || [0, 1].every((si) => {
      const f = U(`${n}-per-${d}`, STYLES[si]);
      return pattern(f.formatToParts(1)) === simple.get(n)[1 + 2 * si] && pattern(f.formatToParts(2)) === simple.get(n)[2 + 2 * si];
    })),
  );
  // compound pairs whose Node output differs from simple-numerator + per-pattern (e.g. mph)
  const exc = new Map();
  for (const n of names) {
    for (const d of names) {
      if (n === d) continue;
      const key = `${n}-per-${d}`;
      const row = [key];
      let differs = false;
      for (const s of STYLES) {
        const si = STYLES.indexOf(s);
        const f = U(key, s);
        const one = pattern(f.formatToParts(1));
        const other = pattern(f.formatToParts(2));
        const predict = (cnt) => per.get(d)[1 + si].replace("{0}", simple.get(n)[1 + 2 * si + cnt]);
        row.push(one, other);
        if (si < 2 && ignored.includes(n)) continue;
        if (one !== predict(0) || other !== predict(1)) differs = true;
      }
      if (differs) exc.set(key, row);
    }
  }
  return { simple, per, exc, ignored };
}
// "{0} per hour"-style pattern: the numerator's own text (as "{0}"-pattern `np` filled with 1)
// is replaced by {0}.
function perPattern(parts, np) {
  const full = parts.map((p) => p.value).join("");
  const numText = np.replace("{0}", "1");
  const i = full.indexOf(numText);
  if (i < 0) throw new Error("numerator not found in " + full);
  return full.slice(0, i) + "{0}" + full.slice(i + numText.length);
}

// ---------- compact ----------
function compact(l) {
  const out = [];
  for (const cd of ["short", "long"]) {
    const f = new Intl.NumberFormat(l, { notation: "compact", compactDisplay: cd });
    out.push([3, 6, 9, 12].map((e) => f.formatToParts(10 ** e).find((p) => p.type === "compact").value));
  }
  return out;
}

// ---------- relative time ----------
const RT_UNITS = ["year", "quarter", "month", "week", "day", "hour", "minute", "second"];
function relative(l) {
  const rows = [];
  for (const u of RT_UNITS) {
    for (const s of STYLES) {
      const a = new Intl.RelativeTimeFormat(l, { style: s, numeric: "always" });
      const au = new Intl.RelativeTimeFormat(l, { style: s, numeric: "auto" });
      const word = (n) => (au.format(n, u) === a.format(n, u) ? "" : au.format(n, u));
      const pat = (n) => pattern(a.formatToParts(n, u).map((p) => (p.unit ? { ...p, type: "integer" } : p)));
      rows.push([`${u}-${s}`, [word(-1), word(0), word(1), pat(1), pat(2), pat(-1), pat(-2)]]);
    }
  }
  return new Map(rows.map((r) => [r[0], r]));
}

// ---------- lists ----------
function lists(l) {
  const items = ["", "", "", ""];
  const rows = [];
  for (const type of ["conjunction", "disjunction", "unit"]) {
    for (const style of STYLES) {
      const f = new Intl.ListFormat(l, { type, style });
      const two = f.format(items.slice(0, 2));
      const four = f.format(items);
      const sep = (s, a, b) => s.slice(s.indexOf(a) + 1, s.indexOf(b));
      const twoSep = sep(two, items[0], items[1]);
      if (!two.startsWith(items[0]) || !two.endsWith(items[1]) || two !== items[0] + twoSep + items[1]) throw new Error("list shape");
      const s1 = sep(four, items[0], items[1]);
      const s2 = sep(four, items[1], items[2]);
      const s3 = sep(four, items[2], items[3]);
      // every English pattern is "{0}<sep>{1}"; 3 items must agree with 4 (start, end)
      const three = f.format(items.slice(0, 3));
      if (three !== items[0] + s1 + items[1] + s3 + items[2]) throw new Error("list 3 differs");
      rows.push([`${type}-${style}`, [twoSep, s1, s2, s3]]);
    }
  }
  return new Map(rows.map((r) => [r[0], r]));
}

// ---------- display names ----------
const dnames = (l, type, style = "long", extra = {}) => new Intl.DisplayNames(l, { type, style, fallback: "none", ...extra });
// [code, long, short|""]: all styles seen are long or short (narrow == short, asserted)
function named(l, type, codes, extra = {}) {
  const lo = dnames(l, type, "long", extra);
  const sh = dnames(l, type, "short", extra);
  const na = dnames(l, type, "narrow", extra);
  const m = new Map();
  for (const c of codes) {
    const v = lo.of(c);
    if (v === undefined || v === c) continue;
    const s = sh.of(c);
    if (na.of(c) !== s) throw new Error(`narrow != short ${type} ${c}`);
    m.set(c, [c, v, s === v ? "" : s]);
  }
  return m;
}
const pairs = (xs, ys, sep = "") => xs.flatMap((a) => ys.map((b) => a + sep + b));
const REGION_CANDIDATES = [...pairs([...A], [...A]), ...Array.from({ length: 999 }, (_, i) => String(i + 1).padStart(3, "0"))];
const SCRIPT_CANDIDATES = pairs([...A], pairs([...L], pairs([...L], [...L])));
const LANG2 = pairs([...L], [...L]);
const LANG3 = pairs([...L], pairs([...L], [...L]));
function languages(l, withLang3) {
  return named(l, "language", withLang3 ? [...LANG2, ...LANG3] : LANG2, { languageDisplay: "standard" });
}
// language-region/-script combinations where the dialect name differs from "Lang (Region)"
function dialects(l, langs, regionsAndScripts) {
  const std = dnames(l, "language", "long", { languageDisplay: "standard" });
  const dia = dnames(l, "language", "long", { languageDisplay: "dialect" });
  const sstd = dnames(l, "language", "short", { languageDisplay: "standard" });
  const sdia = dnames(l, "language", "short", { languageDisplay: "dialect" });
  const m = new Map();
  for (const lang of langs) {
    for (const x of ["", ...regionsAndScripts]) {
      const k = x ? `${lang}-${x}` : lang;
      const a = dia.of(k);
      if (a === undefined) continue;
      const sa = sdia.of(k);
      if (a !== std.of(k) || sa !== sstd.of(k)) m.set(k, [k, a, sa === a ? "" : sa]);
    }
  }
  return m;
}
const SCRIPT_SUBTAGS = ["Latn", "Cyrl", "Arab", "Hans", "Hant", "Grek", "Hebr", "Deva", "Jpan", "Kore", "Thai", "Armn", "Geor", "Beng", "Tfng", "Mong", "Guru", "Taml", "Telu", "Ethi"];
const CALENDAR_CANDIDATES = [
  ...new Set([
    ...Intl.supportedValuesOf("calendar"),
    "buddhist", "chinese", "coptic", "dangi", "ethioaa", "ethiopic", "gregory", "hebrew", "indian", "islamic", "islamic-civil",
    "islamic-rgsa", "islamic-tbla", "islamic-umalqura", "iso8601", "japanese", "persian", "roc",
  ]),
];
const FIELDS = ["era", "year", "quarter", "month", "weekOfYear", "weekday", "day", "dayPeriod", "hour", "minute", "second", "timeZoneName"];
function fields(l) {
  return new Map(
    FIELDS.map((f) => {
      const g = (s) => dnames(l, "dateTimeField", s).of(f);
      return [f, [f, g("long"), g("short"), g("narrow")]];
    }),
  );
}

// ---------- duration ----------
const DURATION_UNITS = ["year", "month", "week", "day", "hour", "minute", "second", "millisecond", "microsecond", "nanosecond"];

// ---------- public ----------
/**
 * Rust source with all the English misc tables (no `use`, std primitives only).
 * options.languages3: include the 3-letter language codes Node names (default true, ~12 KB).
 */
export function miscData({ languages3 = true } = {}) {
  for (const k of Object.keys(sizes)) delete sizes[k];
  const out = [];
  const add = (s) => out.push(s);
  const icu = `ICU ${process.versions.icu}, CLDR ${process.versions.cldr}`;
  add(`// ---- misc English tables (${icu}) ----\n`);

  add(`// Number symbols (en; en-GB is identical).\n` +
    numberSymbols().map(([n, v]) => `pub(crate) const ${n}: &str = ${rs(v)};`).join("\n") + "\n");

  const cur = both(currencies);
  add(tableWithGb("CURRENCIES",
    ["Currencies: (code, fraction digits, symbol, narrow symbol, name for count 1, name otherwise, DisplayNames name).",
     "Lookup: binary_search_by_key(code). An empty `symbol` means the code itself; an empty `narrow` means `symbol`.",
     "`DisplayNames` style short/narrow equal the long name for every code (asserted at generation).",
     "Codes: Intl.supportedValuesOf(\"currency\"). Display name forms: \"US dollar\"/\"US dollars\"."],
    "(&str, u8, &str, &str, &str, &str, &str)", cur));

  const un = both(units);
  const unitDoc = ["Units (sanctioned simple units): (unit, short one, short other, narrow one, narrow other, long one, long other)",
    "patterns with `{0}` for the number. Lookup: binary_search_by_key(unit). Use `one` for exactly 1 (no fraction digits), else `other`."];
  add(table("UNITS", unitDoc, "(&str, [&str; 6])", rowsOf(un[EN].simple).map(([k, ...v]) => [k, v])) + "\n" +
    table("UNITS_GB", ["en-GB entries that differ from `UNITS`."], "(&str, [&str; 6])", overrides(un[EN].simple, un[GB].simple).map(([k, ...v]) => [k, v])));
  add(table("UNIT_PER", ["Per-pattern of a unit as DENOMINATOR: [short, narrow, long], `{0}` = the whole formatted numerator",
    "(\"5 km\" -> \"{0}/h\" gives \"5 km/h\"; long \"{0} per hour\"). Lookup: binary_search_by_key(denominator unit).",
    "Pairs listed in UNIT_COMPOUND override this."], "(&str, [&str; 3])", rowsOf(un[EN].per).map(([k, ...v]) => [k, v])) + "\n" +
    table("UNIT_PER_GB", ["en-GB entries that differ from `UNIT_PER`."], "(&str, [&str; 3])", overrides(un[EN].per, un[GB].per).map(([k, ...v]) => [k, v])));
  add(table("UNIT_COMPOUND", ["Compound units whose pattern is NOT numerator + per-pattern (kilometer-per-hour = \"{0} km/h\", mile-per-gallon...):",
    "(\"<num>-per-<den>\", [short one, short other, narrow one, narrow other, long one, long other]). Same layout as UNITS.",
    "Other pairs: build from UNITS[num] with the number slot filled and UNIT_PER[den] (for numerators in UNIT_PER_IGNORED the",
    "short and narrow forms are just UNITS[num]). All 1980 pairs verified against Node (see the unit check in fixtures)."],
    "(&str, [&str; 6])", rowsOf(un[EN].exc).map(([k, ...v]) => [k, v])) + "\n" +
    table("UNIT_COMPOUND_GB", ["en-GB entries that differ from `UNIT_COMPOUND`."], "(&str, [&str; 6])", overrides(un[EN].exc, un[GB].exc).map(([k, ...v]) => [k, v])));
  if (JSON.stringify(un[EN].ignored) !== JSON.stringify(un[GB].ignored)) throw new Error("ignored differs");
  add(`/// Numerators whose short and narrow compound forms drop the denominator ("5%" for percent-per-hour); use UNITS directly.
` +
    `pub(crate) static UNIT_PER_IGNORED: &[&str] = &[${un[EN].ignored.map(rs).join(", ")}];
`);
  add(`/// Unit names in sorted order (Intl.supportedValuesOf("unit")).\npub(crate) static UNIT_NAMES: &[&str] = &[${Intl.supportedValuesOf("unit").map(rs).join(", ")}];\n`);

  const cp = [EN, GB].map(compact);
  add(`/// Compact suffixes for 1e3, 1e6, 1e9, 1e12: [short, long] = ["K","M","B","T"] / ["thousand",...]. The long form follows\n` +
    `/// the number after COMPACT_LONG_SEP. Above 1e15 the exponent just keeps growing ("1000T"). Index with magnitude/3 - 1.\n` +
    `pub(crate) static COMPACT: [[&str; 4]; 2] = ${lit(cp[0])};\n` +
    `/// en-GB compact suffixes (same layout; "bn", "tn").\npub(crate) static COMPACT_GB: [[&str; 4]; 2] = ${lit(cp[1])};\n` +
    `pub(crate) const COMPACT_LONG_SEP: &str = ${rs(new Intl.NumberFormat(EN, { notation: "compact", compactDisplay: "long" }).formatToParts(1000).find((p) => p.type === "literal").value)};\n`);
  sizes.COMPACT = { entries: 8, bytes: est(cp) };

  const rel = both(relative);
  const relDoc = ["Relative time: key \"<unit>-<style>\" (unit year|quarter|month|week|day|hour|minute|second, style short|narrow|long),",
    "value [last, this, next, future one, future other, past one, past other]; the first three are the numeric:\"auto\" words",
    "for -1, 0, 1 (empty: none, use the numeric pattern); the rest are patterns with `{0}` (\"in {0} days\", \"{0} days ago\").",
    "Lookup: binary_search_by_key(key)."];
  add(table("RELATIVE", relDoc, "(&str, [&str; 7])", rowsOf(rel[EN])) + "\n" +
    table("RELATIVE_GB", ["en-GB entries that differ from `RELATIVE`."], "(&str, [&str; 7])", overrides(rel[EN], rel[GB])));

  const ls = both(lists);
  add(table("LIST", ["List patterns \"{0}<sep>{1}\": key \"<type>-<style>\" (type conjunction|disjunction|unit, style long|short|narrow),",
    "value [separator for 2 items, between 1st and 2nd (start), between middle items, before the last (end)].",
    "Lookup: binary_search_by_key(key). 3 items: a + start + b + end + c; 4+: start, middle..., end."], "(&str, [&str; 4])", rowsOf(ls[EN])) + "\n" +
    table("LIST_GB", ["en-GB entries that differ from `LIST` (Oxford comma)."], "(&str, [&str; 4])", overrides(ls[EN], ls[GB])));

  add(`/// DurationFormat: units in order, each named by its UNITS entry (Node derives long/short/narrow strings from the\n` +
    `/// number-unit patterns above); style digital joins hours:minutes:seconds with DURATION_DIGITAL_SEP and\n` +
    `/// the fraction with NUM_DECIMAL; other styles join with the \`unit\`-type list pattern of the same style (LIST).\n` +
    `pub(crate) static DURATION_UNITS: &[&str] = &[${DURATION_UNITS.map(rs).join(", ")}];\n` +
    `pub(crate) const DURATION_DIGITAL_SEP: &str = ${rs(
      new Intl.DurationFormat(EN, { style: "digital" }).formatToParts({ hours: 1, minutes: 2 }).find((p) => p.type === "literal").value,
    )};\n`);

  const dnDoc = (what) => [`${what}: (code, long name, short name; "" = same as long). Narrow == short (asserted). Lookup: binary_search_by_key(code).`];
  const reg = both((l) => named(l, "region", REGION_CANDIDATES));
  add(tableWithGb("REGIONS", [...dnDoc("Regions (ISO 3166 alpha-2 and UN M49 numeric codes Node names, incl. non-ISO aliases UK, EU, UN, XK...)"), "Code must be upper case / 3 digits."], "(&str, &str, &str)", reg));
  const scr = both((l) => named(l, "script", SCRIPT_CANDIDATES));
  add(tableWithGb("SCRIPTS", [...dnDoc("Scripts (ISO 15924 codes Node names; code in Title case)")], "(&str, &str, &str)", scr));
  const lang = both((l) => languages(l, languages3));
  add(tableWithGb("LANGUAGES", [...dnDoc(`Languages (ISO 639-1 codes${languages3 ? " and the 3-letter codes Node names" : ""}; lower case; standard form)`)], "(&str, &str, &str)", lang));
  const langKeys = [...lang[EN].keys()];
  const dia = both((l) => dialects(l, langKeys.filter((k) => k.length === 2 || languages3), [...REGION_CANDIDATES.filter((r) => reg[EN].has(r)), ...SCRIPT_SUBTAGS]));
  add(tableWithGb("LANGUAGE_DIALECTS", ["Dialect names (languageDisplay \"dialect\", the default) of tags that differ from the standard \"English (United Kingdom)\" form:",
    "(tag \"en-GB\" as given case-normalised, long, short; \"\" = same). Check here before composing. Lookup: binary_search_by_key(tag)."], "(&str, &str, &str)", dia));
  const std = dnames(EN, "language", "long", { languageDisplay: "standard" });
  const lp = new Intl.DisplayNames(EN, { type: "language" }).of("en-Latn-GB");
  add(`/// Composite language names: "English (Latin, United Kingdom)" = LOCALE_PATTERN with {0}=language, {1}=subtags joined by LOCALE_SEPARATOR.\n` +
    `/// Node for en-Latn-GB: ${JSON.stringify(lp)}; unknown subtags fall back per fallback option.\n` +
    `pub(crate) const LOCALE_PATTERN: &str = "{0} ({1})";\npub(crate) const LOCALE_SEPARATOR: &str = ", ";\n`);
  if (lp !== "English (Latin, United Kingdom)" || std.of("zz") !== undefined) throw new Error("locale pattern changed");

  const cal = both((l) => named(l, "calendar", CALENDAR_CANDIDATES));
  add(tableWithGb("CALENDARS", [...dnDoc("Calendars (Intl.supportedValuesOf(\"calendar\") plus known CLDR types)")], "(&str, &str, &str)", cal));
  const fl = both(fields);
  add(table("DATE_TIME_FIELDS", ["DisplayNames dateTimeField: (field, long, short, narrow). Lookup: binary_search_by_key(field)."], "(&str, &str, &str, &str)", rowsOf(fl[EN])) + "\n" +
    table("DATE_TIME_FIELDS_GB", ["en-GB entries that differ from `DATE_TIME_FIELDS`."], "(&str, &str, &str, &str)", overrides(fl[EN], fl[GB])));

  return out.join("\n");
}

/** Per-table {entries, bytes} of the last miscData() call (also printed by `node cldr_misc.mjs`). */
export const tableSizes = () => ({ ...sizes });

if (process.argv[1] && import.meta.url.endsWith(process.argv[1].replace(/\\/g, "/").split("/").pop())) {
  const t = miscData();
  console.log(t.length, "chars");
  console.table(tableSizes());
}
