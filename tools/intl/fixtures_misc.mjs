// Node-generated fixtures for NumberFormat, PluralRules, RelativeTimeFormat, ListFormat,
// DisplayNames, DurationFormat and Collator. `miscFixtures()` returns { "number.tsv": rows, ... };
// tools/intl/fixture_io.mjs serializes rows (tab-separated, escaped). Oracle: Node's ICU/CLDR.
//
// VALUE TOKENS (a field described as "token" is text with these extensions to JSON):
//   undefined | NaN | Infinity | -Infinity | -0 | 123n (BigInt) | any JSON number/string/bool/null
//   [tok, ...]  arrays and {"key": tok, ...} FLAT objects (values are scalars, never nested; an
//   options bag or a duration is one such object). A key with value `undefined` is present-but-undefined.
//   Numbers are JS-printed (1e+21, 1.5, 5e-324); parse with f64. A JSON string token is always a JS string.
// RESULT fields: plain text (the formatted string, raw), or `!RangeError` / `!TypeError` (the
//   constructor or call threw that error), or the text `undefined` (the call returned JS undefined,
//   e.g. DisplayNames.of with fallback "none"), or JSON text: parts = JSON array of
//   {"type":..,"value":..[,"unit":..][,"source":..]} (all string values, Node's key order);
//   resolved = flat object token in Node's property order (strings, numbers, booleans; the
//   pluralCategories value is an array of strings).
// Every row has exactly 6 fields; unused ones are empty strings. `locales` is a token: a JSON
// string, an array of strings, or undefined. `options` is a token object, `undefined` or null.
//
// number.tsv      kind, locales, options, x, y, expected
//   kind: format | parts | range | rangeparts | resolved. x: token input (numbers, `123n` BigInt,
//   strings like `"1e3"`, NaN...); y: second token for range kinds, else "". resolved: x, y empty.
//   (expected for range kinds is the text, or the parts JSON for rangeparts.)
// plural.tsv      kind, locales, options, x, y, expected     kind: select | range | resolved
//   (range = selectRange(x, y); expected is the category)
// relative.tsv    kind, locales, options, value, unit, expected   kind: format | parts | resolved
//   (value and unit are tokens; in parts the number's parts carry "unit")
// list.tsv        kind, locales, options, items, "", expected      kind: format | parts | resolved
//   items: token array (a non-string item gives !TypeError), or a bare token for non-iterables.
// display.tsv     kind, locales, options, code, "", expected       kind: of | resolved
//   code: token; the constructor throwing is the same `!Error` expected.
// duration.tsv    kind, locales, options, duration, "", expected   kind: format | parts | resolved
//   duration: token flat object (integers) or a bare token for invalid input.
// collator.tsv    kind, locales, options, a, b, expected   kind: compare | resolved
//   a, b: tokens (JSON strings, or others for error/coercion cases). expected for compare:
//   -1 | 0 | 1. String.prototype.localeCompare(a, b, locales, options) is the same data.
//   Locales may carry -u- keywords (kn, kf, co, ka, kc, ks); `options` win over them.

const enc = (v) => {
  if (v === undefined) return "undefined";
  if (typeof v === "bigint") return `${v}n`;
  if (typeof v === "number") return Object.is(v, -0) ? "-0" : Number.isNaN(v) ? "NaN" : v === Infinity ? "Infinity" : v === -Infinity ? "-Infinity" : String(v);
  if (typeof v === "string" || typeof v === "boolean" || v === null) return JSON.stringify(v);
  if (Array.isArray(v)) return "[" + v.map(enc).join(",") + "]";
  return "{" + Object.entries(v).map(([k, x]) => `${JSON.stringify(k)}:${enc(x)}`).join(",") + "}";
};
const attempt = (f) => {
  try {
    const r = f();
    return r === undefined ? "undefined" : String(r);
  } catch (e) {
    if (e instanceof RangeError || e instanceof TypeError) return `!${e.name}`;
    throw e;
  }
};
const json = (f) => attempt(() => enc(f()));
const parts = (ps) => JSON.stringify(ps.map((p) => ({ ...p })));
const L = enc;

let files = {};
const out = (file, row) => (files[file] ||= []).push(row);

const N = (loc, o) => new Intl.NumberFormat(loc, o);
const P = (loc, o) => new Intl.PluralRules(loc, o);
const R = (loc, o) => new Intl.RelativeTimeFormat(loc, o);
const LF = (loc, o) => new Intl.ListFormat(loc, o);
const D = (loc, o) => new Intl.DisplayNames(loc, o);
const DF = (loc, o) => new Intl.DurationFormat(loc, o);
const C = (loc, o) => new Intl.Collator(loc, o);

function numbers() {
  const INPUTS = [0, -0, 1, -1, 0.5, 1.5, -1.5, 2.5, 1.005, 1234.5678, 123456.789, 0.000001234, 1e-7, 123456789, 1e21, NaN, Infinity, -Infinity, 12345678901234567890n, "1.00", "1e3", " 12 ", "0x10", "123456789012345678901234567890.123456789", 999999, 999.95, 1e8, 99999.5];
  const FEW = [0, -0, 1, -1.5, 1234.5678, 0.000001234, 123456789, 1e21, NaN, -Infinity, 12345678901234567890n, "1.00", 999.95];
  const TINY = [1, -1234.5, 0.5, NaN];
  const sets = [];
  const ns = (o, inputs = FEW, locs = ["en"], kinds = ["format"]) => sets.push({ o, inputs, locs, kinds });
  ns({}, INPUTS, ["en", "en-US", "en-GB"], ["format", "parts"]);
  ns(undefined, TINY);
  for (const o of [
    { minimumIntegerDigits: 3 }, { minimumIntegerDigits: 21 }, { minimumFractionDigits: 2 }, { maximumFractionDigits: 0 }, { maximumFractionDigits: 5 },
    { minimumFractionDigits: 1, maximumFractionDigits: 3 }, { minimumFractionDigits: 3, maximumFractionDigits: 3 }, { minimumFractionDigits: 20 }, { maximumFractionDigits: 100 },
    { minimumSignificantDigits: 3 }, { maximumSignificantDigits: 3 }, { minimumSignificantDigits: 2, maximumSignificantDigits: 4 }, { maximumSignificantDigits: 1 }, { maximumSignificantDigits: 21 },
    { useGrouping: false }, { useGrouping: true }, { useGrouping: "always" }, { useGrouping: "min2" }, { useGrouping: "auto" }, { useGrouping: "true" }, { useGrouping: "false" },
    { signDisplay: "auto" }, { signDisplay: "never" }, { signDisplay: "always" }, { signDisplay: "exceptZero" }, { signDisplay: "negative" },
    { trailingZeroDisplay: "stripIfInteger", minimumFractionDigits: 2 }, { trailingZeroDisplay: "stripIfInteger" }, { trailingZeroDisplay: "auto", minimumFractionDigits: 2 },
    { minimumFractionDigits: 2, maximumFractionDigits: 2, roundingPriority: "morePrecision", maximumSignificantDigits: 3 },
    { minimumFractionDigits: 2, maximumFractionDigits: 2, roundingPriority: "lessPrecision", maximumSignificantDigits: 3 },
    { roundingPriority: "morePrecision" }, { roundingPriority: "lessPrecision" },
  ]) ns(o, o.useGrouping !== undefined ? [1234, 12345678, 123, 1e21, -1234567] : o.signDisplay ? [0, -0, 1, -1, NaN, 1.5] : FEW);
  const RM = ["ceil", "floor", "expand", "trunc", "halfCeil", "halfFloor", "halfExpand", "halfTrunc", "halfEven"];
  for (const roundingMode of RM) {
    ns({ maximumFractionDigits: 0, roundingMode }, [-2.5, -1.5, -0.5, 0.5, 1.5, 2.5, 1.2, -1.2, 1.7, -1.7, 0, -0.0001]);
    ns({ maximumFractionDigits: 1, roundingMode }, [0.25, 0.35, -0.25, 1.05, 0.04, -0.04]);
    ns({ maximumSignificantDigits: 2, roundingMode }, [1.25, 12.5, 125, -125, 1.35]);
  }
  for (const roundingIncrement of [1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000, 2000, 2500, 5000]) {
    ns({ roundingIncrement, minimumFractionDigits: 2, maximumFractionDigits: 2 }, [0, 1.234, 12.34, -0.37, 2.5, 99.99]);
    ns({ roundingIncrement, minimumFractionDigits: 0, maximumFractionDigits: 0 }, [0, 7, 15, 1234, -37]);
  }
  ns({ roundingIncrement: 5, roundingMode: "ceil", minimumFractionDigits: 1, maximumFractionDigits: 1 }, [1.01, 1.06, -1.01]);
  ns({ roundingIncrement: 5, trailingZeroDisplay: "stripIfInteger", minimumFractionDigits: 2, maximumFractionDigits: 2 }, [1.01, 1.04, 2]);
  ns({ style: "percent" }, [0, 0.5, 1, 0.1234, -0.256, 12, 0.001, NaN, Infinity, 1e21, "0.5"], ["en", "en-GB"], ["format", "parts"]);
  ns({ style: "percent", minimumFractionDigits: 1 }, [0.1234, 0.5]);
  ns({ style: "percent", maximumFractionDigits: 2, signDisplay: "always" }, [0.12345, -0.5, 0]);
  const CUR = ["USD", "EUR", "GBP", "JPY", "BHD", "CNY", "INR", "CHF", "AED", "KRW", "XAF", "AUD", "CAD", "BRL", "XXX", "usd", "XTS", "CLF", "MRU"];
  for (const currency of CUR) ns({ style: "currency", currency }, [0, -0, 1.5, -1234.567, 1234567.891, NaN], ["en", "en-GB"], currency === "USD" ? ["format", "parts"] : ["format"]);
  for (const currencyDisplay of ["symbol", "narrowSymbol", "code", "name"]) {
    for (const currency of ["USD", "EUR", "AED", "CAD", "JPY", "GBP", "CNY", "BRL"]) {
      ns({ style: "currency", currency, currencyDisplay }, [1, 1.5, -2, 1234.5, 0], ["en", "en-GB"], currency === "EUR" ? ["format", "parts"] : ["format"]);
    }
  }
  for (const currencySign of ["standard", "accounting"]) {
    for (const signDisplay of ["auto", "never", "always", "exceptZero", "negative"]) ns({ style: "currency", currency: "USD", currencySign, signDisplay }, [-1, 0, -0, 5, NaN], ["en"], ["format", "parts"]);
    ns({ style: "currency", currency: "EUR", currencySign, currencyDisplay: "code" }, [-5, 5]);
    ns({ style: "currency", currency: "EUR", currencySign, currencyDisplay: "name" }, [-5, 5]);
  }
  ns({ style: "currency", currency: "USD", minimumFractionDigits: 0 }, [1, 1.5, 1234]);
  ns({ style: "currency", currency: "USD", maximumFractionDigits: 0 }, [1, 1.5, 1234.5]);
  ns({ style: "currency", currency: "JPY", minimumFractionDigits: 2 }, [1, 1.5]);
  ns({ style: "currency", currency: "USD", useGrouping: false }, [1234567]);
  ns({ style: "currency", currency: "USD", notation: "compact" }, [1234, 1234567, 999999, 1e12, 0.5], ["en", "en-GB"], ["format", "parts"]);
  ns({ style: "currency", currency: "USD", notation: "compact", compactDisplay: "long" }, [1234, 1234567, 1e9]);
  ns({ style: "currency", currency: "USD", currencyDisplay: "name", notation: "compact", compactDisplay: "long" }, [1234, 1234567]);
  ns({ style: "currency", currency: "USD", notation: "scientific" }, [1234, 0.00123]);
  ns({ style: "currency", currency: "USD", roundingIncrement: 5, minimumFractionDigits: 2, maximumFractionDigits: 2 }, [1.23, 1.28]);
  ns({ style: "currency", currency: "USD", maximumSignificantDigits: 3 }, [1234.567, 0.0123]);
  const UNITS = Intl.supportedValuesOf("unit");
  for (const unit of UNITS) {
    for (const unitDisplay of ["short", "narrow", "long"]) ns({ style: "unit", unit, unitDisplay }, [1, 2.5, -0, 1234567.5], ["en"], unitDisplay === "long" && unit === "kilometer" ? ["format", "parts"] : ["format"]);
    ns({ style: "unit", unit }, [1, 16], ["en-GB"]);
  }
  for (const unit of ["kilometer-per-hour", "mile-per-hour", "meter-per-second", "mile-per-gallon", "liter-per-kilometer", "byte-per-second", "percent-per-day", "kilobyte-per-second", "gram-per-liter", "celsius-per-hour", "hour-per-day", "megabit-per-second", "foot-per-second", "inch-per-year", "second-per-meter", "gallon-per-mile", "fluid-ounce-per-minute"]) {
    for (const unitDisplay of ["short", "narrow", "long"]) ns({ style: "unit", unit, unitDisplay }, [1, 2, 5.5], ["en", "en-GB"], unit === "kilometer-per-hour" ? ["format", "parts"] : ["format"]);
  }
  ns({ style: "unit", unit: "kilometer", unitDisplay: "long", notation: "compact" }, [1234, 1e6, 1]);
  ns({ style: "unit", unit: "byte", unitDisplay: "short", notation: "compact", compactDisplay: "long" }, [1234567, 1]);
  ns({ style: "unit", unit: "bit", unitDisplay: "long", notation: "scientific" }, [1e4, 12345, 1], ["en"], ["format", "parts"]); // must hold: "1E4 bits"
  ns({ style: "unit", unit: "meter", signDisplay: "always" }, [1, -1, 0]);
  ns({ style: "unit", unit: "celsius", minimumFractionDigits: 1 }, [21, -3.25]);
  ns({ style: "unit", unit: "percent" }, [50, 0.5, 1e21]);
  for (const compactDisplay of ["short", "long"]) {
    ns({ notation: "compact", compactDisplay }, [0, 1, 999, 1000, 1234, 12345, 123456, 999999, 1e6, 1.5e6, 12345678, 123456789, 1e9, 2.5e9, 1e12, 1e15, 1e18, 1e21, -1234, -0, 0.5, 0.0123, NaN, Infinity, 12345678901234567890n, "1234567"], ["en", "en-GB"], ["format", "parts"]);
    ns({ notation: "compact", compactDisplay, maximumFractionDigits: 2 }, [1234, 12345, 1234567, 999999, 1.005e6]);
    ns({ notation: "compact", compactDisplay, maximumFractionDigits: 0 }, [1234, 1500, 12345, 999999, 1e9]);
    ns({ notation: "compact", compactDisplay, minimumFractionDigits: 1 }, [1000, 1234, 1e6]);
    ns({ notation: "compact", compactDisplay, maximumSignificantDigits: 3 }, [1234, 123456, 1234567, 999999]);
    // must hold (short, 1e8): "100.00M"
    ns({ notation: "compact", compactDisplay, minimumSignificantDigits: 3, maximumSignificantDigits: 3, minimumFractionDigits: 2, maximumFractionDigits: 2, roundingPriority: "morePrecision" }, [1e8, 1e4, 12345, 1e3, 1234567]);
    ns({ notation: "compact", compactDisplay, minimumFractionDigits: 2, maximumFractionDigits: 2, roundingPriority: "lessPrecision", maximumSignificantDigits: 3 }, [1e8, 12345, 1234567]);
    ns({ notation: "compact", compactDisplay, roundingMode: "floor" }, [1999, 1999999, -1999]);
    ns({ notation: "compact", compactDisplay, useGrouping: "always" }, [1e4, 1e15, 1e18]);
    ns({ notation: "compact", compactDisplay, signDisplay: "always" }, [1234, -1234, 0]);
    ns({ notation: "compact", compactDisplay, style: "percent" }, [0.5, 12, 1234.5]);
  }
  for (const notation of ["scientific", "engineering"]) {
    ns({ notation }, [0, -0, 1, 12, 123, 1234, 12345, 123456, 0.0123, 0.000123, 1e-7, -1234.5678, 1e21, NaN, Infinity, 12345678901234567890n, "1e3"], ["en", "en-GB"], ["format", "parts"]);
    ns({ notation, maximumFractionDigits: 1 }, [12345, 0.00123, 999999]);
    ns({ notation, minimumFractionDigits: 2 }, [1, 12345]);
    ns({ notation, maximumSignificantDigits: 2 }, [12345, 0.00123, 99999]);
    ns({ notation, signDisplay: "always" }, [12345, -0.00123, 0]);
    ns({ notation, style: "percent" }, [0.5, 123]);
    ns({ notation, minimumIntegerDigits: 3 }, [12345, 1]);
    ns({ notation, useGrouping: "always" }, [1234567]);
  }
  for (const o of [
    { style: "currency" }, { style: "currency", currency: "US" }, { style: "currency", currency: "US1" }, { style: "currency", currency: 5 }, { currency: "USD", style: "decimal" },
    { style: "unit" }, { style: "unit", unit: "foo" }, { style: "unit", unit: "kilometer-per-foo" }, { style: "unit", unit: "meter-per-" }, { style: "unit", unit: "Meter" }, { style: "unit", unit: "meter-and-second" },
    { style: "foo" }, { notation: "foo" }, { compactDisplay: "foo" }, { signDisplay: "foo" }, { currencyDisplay: "foo", style: "currency", currency: "USD" }, { unitDisplay: "foo", style: "unit", unit: "meter" }, { currencySign: "foo", style: "currency", currency: "USD" },
    { minimumFractionDigits: -1 }, { minimumFractionDigits: 101 }, { maximumFractionDigits: 101 }, { minimumFractionDigits: 5, maximumFractionDigits: 2 }, { minimumSignificantDigits: 0 }, { maximumSignificantDigits: 22 }, { minimumSignificantDigits: 5, maximumSignificantDigits: 2 },
    { minimumIntegerDigits: 0 }, { minimumIntegerDigits: 22 }, { minimumFractionDigits: "x" },
    { roundingIncrement: 3 }, { roundingIncrement: 0 }, { roundingIncrement: 5001 }, { roundingIncrement: 5, maximumSignificantDigits: 3 }, { roundingIncrement: 5, roundingPriority: "morePrecision" }, { roundingIncrement: 5, minimumFractionDigits: 0, maximumFractionDigits: 2 },
    { roundingMode: "foo" }, { roundingPriority: "foo" }, { trailingZeroDisplay: "foo" }, { useGrouping: "foo" }, { useGrouping: "yes" }, { useGrouping: 1 },
    { numberingSystem: "foo" }, { numberingSystem: "arab" }, { numberingSystem: "latn" },
  ]) ns(o, [1.5]);
  ns({ style: "currency", currency: "USD" }, [12345678901234567890n, "1e3", "  7 ", "0b11", "0o17", "-0", "abc", "", "1,5", "Infinity", "-Infinity", "+5"]);
  ns({ maximumFractionDigits: 20 }, [0.1, 0.3, 1.005, 123456789.123456789, 5e-324, 1.7976931348623157e308, 2 ** 53, 2 ** 53 + 2]);
  ns({ maximumFractionDigits: 2 }, [1.005, 1.015, 1.025, 8.345, 0.125, 0.135, 1.255, 10.235, 1e-7, 4.35, 1.45]);
  ns({ maximumSignificantDigits: 3 }, [1.005, 123456, 0.00012345, 1e21, 99.95, 999.5, 9999.5]);
  ns({ minimumIntegerDigits: 2 }, [-5, 0, 5.5, "7"]);

  for (const { o, inputs, locs, kinds } of sets) {
    for (const loc of locs) for (const x of inputs) {
      const base = [L(loc), L(o), L(x)];
      if (kinds.includes("format")) out("number.tsv", ["format", ...base, "", attempt(() => N(loc, o).format(x))]);
      if (kinds.includes("parts")) out("number.tsv", ["parts", ...base, "", attempt(() => parts(N(loc, o).formatToParts(x)))]);
    }
  }
  for (const loc of [undefined, "en", ["en-US"], ["de", "en-GB"], ["fr"], "en-u-nu-latn", "en-GB-u-nu-latn", "en-AU", "en-x-foo", "xx", "en_US", "", ["en", "zz"], "EN-gb", "en-u-nu-arab"])
    for (const o of [undefined, { style: "currency", currency: "USD" }, { notation: "compact" }]) out("number.tsv", ["format", L(loc), L(o), L(1234567.891), "", attempt(() => N(loc, o).format(1234567.891))]);
  const rangeCases = [[1, 5], [1, 1], [1.5, 1.5], [0, 0], [-5, 5], [5, 1], [1, 1000000], [1e21, 2e21], ["1", "2"], [1n, 5n], [1, Infinity], [-Infinity, 5], [NaN, 1], [1, NaN], [undefined, 1], [1, undefined], [-0, 0], [0.001, 0.0012], [99.99, 100.01], [1000, 2000]];
  const rangeOpts = [undefined, { style: "currency", currency: "USD" }, { style: "currency", currency: "EUR", currencyDisplay: "name" }, { style: "percent" }, { style: "unit", unit: "kilometer" }, { style: "unit", unit: "kilometer", unitDisplay: "long" },
    { notation: "compact" }, { notation: "compact", compactDisplay: "long" }, { maximumFractionDigits: 0 }, { notation: "scientific" }, { signDisplay: "always" }, { signDisplay: "never" }, { style: "currency", currency: "USD", currencySign: "accounting" }, { minimumFractionDigits: 2 }];
  rangeOpts.forEach((o) => rangeCases.forEach(([x, y], i) => {
    out("number.tsv", ["range", L("en"), L(o), L(x), L(y), attempt(() => N("en", o).formatRange(x, y))]);
    if (i < 7) out("number.tsv", ["rangeparts", L("en"), L(o), L(x), L(y), attempt(() => parts(N("en", o).formatRangeToParts(x, y)))]);
  }));
  for (const [x, y] of [[1, 5], [1, 1], [1234, 5678]]) for (const o of [undefined, { style: "currency", currency: "GBP" }, { notation: "compact" }]) {
    out("number.tsv", ["range", L("en-GB"), L(o), L(x), L(y), attempt(() => N("en-GB", o).formatRange(x, y))]);
    out("number.tsv", ["rangeparts", L("en-GB"), L(o), L(x), L(y), attempt(() => parts(N("en-GB", o).formatRangeToParts(x, y)))]);
  }
  const res = (loc, o) => out("number.tsv", ["resolved", L(loc), L(o), "", "", json(() => N(loc, o).resolvedOptions())]);
  for (const loc of ["en", "en-US", "en-GB", undefined, "en-u-nu-latn", "en-AU", ["xx", "en-GB"]]) res(loc, undefined);
  for (const o of [{ style: "currency", currency: "USD" }, { style: "currency", currency: "JPY", currencyDisplay: "code", currencySign: "accounting" }, { style: "unit", unit: "kilometer-per-hour", unitDisplay: "long" }, { style: "percent" }, { notation: "compact" }, { notation: "compact", compactDisplay: "long" },
    { notation: "scientific", maximumSignificantDigits: 3 }, { notation: "engineering", minimumFractionDigits: 2 }, { minimumSignificantDigits: 2 }, { maximumSignificantDigits: 5 }, { useGrouping: false }, { useGrouping: "min2" }, { useGrouping: true },
    { roundingIncrement: 5, minimumFractionDigits: 2, maximumFractionDigits: 2 }, { roundingMode: "halfEven", signDisplay: "exceptZero", trailingZeroDisplay: "stripIfInteger" }, { roundingPriority: "morePrecision", maximumSignificantDigits: 3 }, { roundingPriority: "lessPrecision", maximumSignificantDigits: 3, minimumFractionDigits: 2 },
    { minimumIntegerDigits: 4 }, { maximumFractionDigits: 0 }, { minimumFractionDigits: 4 }, { style: "currency", currency: "BHD" }, { style: "currency", currency: "usd" }, { notation: "compact", style: "currency", currency: "USD" }, { notation: "compact", maximumFractionDigits: 2 }, { style: "currency", currency: "USD", maximumFractionDigits: 0 }, { style: "currency", currency: "USD", minimumFractionDigits: 5 }, { signDisplay: "negative" }])
    res("en-US", o);
  for (const o of [{ style: "currency", currency: "EUR" }, { notation: "compact" }]) res("en-GB", o);
  for (const o of [{ style: "currency" }, { roundingIncrement: 3 }]) res("en", o);
}

function plurals() {
  const pn = [-1, 0, -0, 1, 1.5, 2, 3, 4, 5, 10, 11, 12, 13, 14, 21, 22, 23, 24, 100, 101, 102, 103, 111, 112, 113, 121, 1000, 1001, 1e6, 1.0000001, 0.5, 1e21, 1e21 + 1e6, NaN, Infinity, "1", "1.0", "2", 12345678901234567890n, 2 ** 53, "abc", undefined];
  for (const type of ["cardinal", "ordinal", undefined]) {
    const o = type ? { type } : undefined;
    for (const loc of ["en", "en-GB"]) for (const x of pn) out("plural.tsv", ["select", L(loc), L(o), L(x), "", attempt(() => P(loc, o).select(x))]);
  }
  for (const o of [{ minimumFractionDigits: 1 }, { minimumFractionDigits: 2 }, { maximumFractionDigits: 0 }, { maximumFractionDigits: 1 }, { minimumIntegerDigits: 3 }, { minimumSignificantDigits: 3 }, { maximumSignificantDigits: 1 }, { maximumSignificantDigits: 2 },
    { type: "ordinal", minimumFractionDigits: 1 }, { type: "ordinal", maximumFractionDigits: 0 }, { roundingIncrement: 5, minimumFractionDigits: 1, maximumFractionDigits: 1 }, { roundingMode: "floor", maximumFractionDigits: 0 }, { roundingPriority: "morePrecision", maximumSignificantDigits: 2, maximumFractionDigits: 1 }, { trailingZeroDisplay: "stripIfInteger", minimumFractionDigits: 2 }]) {
    for (const x of [0, 1, 1.5, 1.99, 2, 2.5, 11, 21, 0.99, 0.999, 1.001, 100, 1000000, 1e21, 1.05, 0.5]) out("plural.tsv", ["select", L("en"), L(o), L(x), "", attempt(() => P("en", o).select(x))]);
  }
  for (const o of [undefined, { type: "ordinal" }, { minimumFractionDigits: 2 }, { maximumFractionDigits: 0 }, { minimumSignificantDigits: 2, maximumSignificantDigits: 4 }, { type: "ordinal", maximumFractionDigits: 0 }, { roundingIncrement: 5 }, { roundingMode: "floor" }, { type: "bogus" }, { minimumFractionDigits: 101 }, { roundingIncrement: 3 }, { notation: "compact" }])
    for (const loc of ["en", "en-GB", "en-US", undefined, ["xx", "en-GB"], "en-u-nu-latn"]) {
      if (loc !== "en" && o && Object.keys(o).length) continue;
      out("plural.tsv", ["resolved", L(loc), L(o), "", "", json(() => P(loc, o).resolvedOptions())]);
    }
  const rg = [[0, 1], [1, 2], [1, 1], [1, 5], [2, 1], [0, 0], [1.5, 2], [21, 22], [1, 1000], [-1, 1], [NaN, 1], [1, NaN], [undefined, 1], [1, undefined], [Infinity, 1], ["1", "2"], [1n, 2n]];
  for (const o of [undefined, { type: "ordinal" }, { minimumFractionDigits: 1 }, { type: "ordinal", maximumFractionDigits: 0 }])
    for (const [x, y] of rg) out("plural.tsv", ["range", L("en"), L(o), L(x), L(y), attempt(() => P("en", o).selectRange(x, y))]);
}

function relatives() {
  const RU = ["year", "quarter", "month", "week", "day", "hour", "minute", "second"];
  const rvals = [-2, -1, -0, 0, 1, 2, 1.5, -1.5, 3, 1000, 1234.5, 0.5];
  for (const loc of ["en", "en-GB"]) for (const style of ["long", "short", "narrow"]) for (const numeric of ["always", "auto"]) {
    const o = { style, numeric };
    const vals = loc === "en" && style === "long" ? rvals : [-1, 0, 1, 2, -2, 1.5, -0];
    for (const unit of RU) for (const v of vals) {
      out("relative.tsv", ["format", L(loc), L(o), L(v), unit, attempt(() => R(loc, o).format(v, unit))]);
      if (loc === "en" && style === "long" && [-1, 1, 1.5, 1234.5].includes(v)) out("relative.tsv", ["parts", L(loc), L(o), L(v), unit, attempt(() => parts(R(loc, o).formatToParts(v, unit)))]);
    }
  }
  for (const v of [-1, 1, 2]) for (const style of ["short", "narrow"]) for (const unit of RU) {
    const o = { style, numeric: "auto" };
    out("relative.tsv", ["parts", L("en"), L(o), L(v), unit, attempt(() => parts(R("en", o).formatToParts(v, unit)))]);
  }
  for (const unit of RU.map((u) => u + "s")) for (const v of [1, 2, -1]) out("relative.tsv", ["format", L("en"), "undefined", L(v), unit, attempt(() => R("en").format(v, unit))]);
  for (const [v, unit] of [[1, "fortnight"], [1, "Day"], [1, ""], [1, undefined], [NaN, "day"], [Infinity, "day"], [-Infinity, "day"], [undefined, "day"], ["3", "day"], ["abc", "day"], [1n, "day"], [null, "day"], [true, "day"], [1, "century"], [1, "millisecond"], [1, "quarters"]])
    out("relative.tsv", ["format", L("en"), "undefined", L(v), L(unit), attempt(() => R("en").format(v, unit))]);
  for (const o of [{ style: "bogus" }, { numeric: "bogus" }, { numberingSystem: "foo" }, null]) out("relative.tsv", ["format", L("en"), L(o), "1", "day", attempt(() => R("en", o).format(1, "day"))]);
  for (const o of [undefined, { style: "short" }, { numeric: "auto" }, { style: "narrow", numeric: "auto" }, {}])
    for (const loc of ["en", "en-GB", "en-US", undefined, ["xx", "en-GB"], "en-u-nu-latn", "en-u-nu-arab"]) if (loc === "en" || (!o || !Object.keys(o).length)) out("relative.tsv", ["resolved", L(loc), L(o), "", "", json(() => R(loc, o).resolvedOptions())]);
}

function lists() {
  const itemSets = [[], ["Apples"], ["Apples", "Pears"], ["Apples", "Pears", "Plums"], ["Apples", "Pears", "Plums", "Figs"], ["Apples", "Pears", "Plums", "Figs", "Dates"], ["a, b", "c and d", "e"], ["", "x"], ["1", "2", "3"], ["5 km", "10 m", "3 s"]];
  for (const loc of ["en", "en-GB", "en-US"]) for (const type of ["conjunction", "disjunction", "unit"]) for (const style of ["long", "short", "narrow"]) {
    const o = { type, style };
    for (const items of itemSets) {
      if (loc === "en-US" && items.length > 3) continue;
      out("list.tsv", ["format", L(loc), L(o), L(items), "", attempt(() => LF(loc, o).format(items))]);
      if (loc !== "en-US" && [0, 2, 3, 4].includes(items.length)) out("list.tsv", ["parts", L(loc), L(o), L(items), "", attempt(() => parts(LF(loc, o).formatToParts(items)))]);
    }
  }
  for (const items of [["a", "b", "c"], ["a", "b"]]) for (const o of [undefined, {}, { style: "short" }, { type: "unit" }, { type: "disjunction" }, { type: "bogus" }, { style: "bogus" }, { localeMatcher: "lookup" }, { localeMatcher: "bogus" }, null])
    out("list.tsv", ["format", L("en"), L(o), L(items), "", attempt(() => LF("en", o).format(items))]);
  for (const items of [[1], ["a", 1], [undefined], ["a", null], [{}], ["a", "b", ["c"]], undefined, null, 5])
    out("list.tsv", ["format", L("en"), "undefined", L(items), "", attempt(() => LF("en").format(items))]);
  for (const o of [undefined, { type: "unit", style: "narrow" }, { type: "disjunction" }, { style: "short" }])
    for (const loc of ["en", "en-GB", "en-US", undefined, ["xx", "en-GB"], "en-u-nu-latn"]) if (loc === "en" || !o) out("list.tsv", ["resolved", L(loc), L(o), "", "", json(() => LF(loc, o).resolvedOptions())]);
}

function displays() {
  const dcodes = {
    region: ["US", "GB", "CA", "DE", "BA", "HK", "MO", "PS", "MM", "CC", "XK", "UN", "EU", "UK", "ZZ", "AA", "QO", "VC", "KN", "UM", "VI", "BL", "us", "gb", "Us", "001", "419", "150", "142", "021", "005", "UN1", "U", "USA", "12", "1234", "", "u1", "999", "000", "CZ", "TR", "IR", "MK", "CD", "CG", "FK", "SJ", "TW", "AX"],
    script: ["Latn", "Cyrl", "Arab", "Hans", "Hant", "Cans", "Xsux", "Zzzz", "Zyyy", "Zinh", "latn", "LATN", "Jpan", "Kore", "Hrkt", "Qaaa", "Abcd", "Lat", "Latin", "", "Zxxx", "Hira", "Kana"],
    language: ["en", "en-US", "en-GB", "en-UK", "en-AU", "en-CA", "fr", "fr-CA", "fr-CH", "de", "de-AT", "de-CH", "es", "es-419", "es-ES", "es-MX", "pt-BR", "pt-PT", "zh", "zh-Hans", "zh-Hant", "zh-Hans-CN", "zh-Hant-TW", "ar", "ar-001", "nl-BE", "fa-AF", "ro-MD", "mo", "sr-ME", "sr-Latn", "sw-CD", "az", "ff", "fil", "haw", "yue", "ceb", "und", "zz", "xx", "root", "EN", "En-gb", "en-gb", "en-Latn-GB", "en-Latn", "en-001", "en-150", "ja", "ko", "ru", "hi", "und-Latn", "en-US-posix", "en-GB-oxendict", "en_US", "e", "english", "en-", "en-u-ca-gregory", "en-x-foo", "ase", "ast", "grc", "gsw", "ckb", "tlh", "zxx", "mul", "mis"],
    currency: ["USD", "EUR", "GBP", "JPY", "CNY", "AED", "XAF", "XXX", "usd", "Usd", "DEM", "ZZZ", "XTS", "BTC", "US", "USDD", "", "CHF", "INR", "MRU", "VES", "BGN", "CZK"],
    calendar: ["gregory", "gregorian", "buddhist", "chinese", "coptic", "dangi", "ethioaa", "ethiopic", "hebrew", "indian", "islamic", "islamic-civil", "islamic-rgsa", "islamic-tbla", "islamic-umalqura", "iso8601", "japanese", "persian", "roc", "GREGORY", "foo", "x", "", "ethiopic-amete-alem", "islamicc"],
    dateTimeField: ["era", "year", "quarter", "month", "weekOfYear", "weekday", "day", "dayPeriod", "hour", "minute", "second", "timeZoneName", "Year", "week", "dayOfYear", "fractionalSecond", "", "foo"],
  };
  const gbCodes = { region: ["US", "GB", "VC", "KN", "UM", "VI", "BL", "ZZ", "001"], language: ["en", "en-GB", "en-US", "ff", "fr", "xx"], currency: ["USD", "EUR", "GBP"], script: ["Latn", "Hans"], calendar: ["gregory"], dateTimeField: ["year", "hour", "weekday", "weekOfYear", "second", "foo"] };
  for (const [type, codes] of Object.entries(dcodes)) {
    for (const loc of ["en", "en-GB"]) for (const style of ["long", "short", "narrow"]) for (const fallback of ["code", "none"]) {
      if (loc === "en-GB" && fallback === "none") continue;
      const base = { type, style, fallback };
      codes.forEach((code, i) => {
        if (loc === "en-GB" && !gbCodes[type].includes(code)) return;
        if (style === "narrow" && i % 3 !== 0) return;
        out("display.tsv", ["of", L(loc), L(base), L(code), "", attempt(() => D(loc, base).of(code))]);
      });
      if (type === "language" && loc === "en" && style !== "narrow") {
        for (const languageDisplay of ["standard", "dialect"]) for (const code of dcodes.language.slice(0, 60)) {
          const o = { ...base, languageDisplay };
          out("display.tsv", ["of", L(loc), L(o), L(code), "", attempt(() => D(loc, o).of(code))]);
        }
      }
    }
  }
  for (const code of [undefined, null, 5, true, {}, "US"]) out("display.tsv", ["of", L("en"), L({ type: "region" }), L(code), "", attempt(() => D("en", { type: "region" }).of(code))]);
  for (const o of [undefined, null, {}, { type: "foo" }, { type: "region", style: "foo" }, { type: "region", fallback: "foo" }, { type: "language", languageDisplay: "foo" }, { type: "region", languageDisplay: "foo" }, { type: "region", localeMatcher: "foo" }, { type: 5 }, { type: "timeZone" }, { type: "collation" }, { type: "variant" }])
    out("display.tsv", ["of", L("en"), L(o), L("US"), "", attempt(() => D("en", o).of("US"))]);
  for (const type of Object.keys(dcodes)) for (const style of [undefined, "short", "narrow"]) for (const fallback of [undefined, "none"]) for (const loc of ["en", "en-GB", undefined, ["xx", "en-US"]]) {
    const o = { type, ...(style ? { style } : {}), ...(fallback ? { fallback } : {}) };
    if (loc !== "en" && (style || fallback)) continue;
    out("display.tsv", ["resolved", L(loc), L(o), "", "", json(() => D(loc, o).resolvedOptions())]);
  }
  for (const languageDisplay of ["standard", "dialect"]) {
    const o = { type: "language", languageDisplay };
    out("display.tsv", ["resolved", L("en"), L(o), "", "", json(() => D("en", o).resolvedOptions())]);
  }
}

function durations() {
  const durs = [
    { hours: 1, minutes: 2, seconds: 3 }, { days: 1, hours: 2, minutes: 3, seconds: 4, milliseconds: 5 }, { years: 1, months: 2, weeks: 3, days: 4 }, { seconds: 0 }, {}, { hours: 0, minutes: 5 }, { minutes: 90 },
    { seconds: 1, milliseconds: 500 }, { milliseconds: 1500 }, { microseconds: 1, nanoseconds: 2 }, { nanoseconds: 999999999 }, { hours: -1, minutes: -30 }, { hours: 1, minutes: -2 }, { hours: 1 }, { seconds: 1 }, { minutes: 1, seconds: 5 },
    { hours: 100, minutes: 5, seconds: 7 }, { years: 2 }, { weeks: 1, days: 1 }, { hours: 1, seconds: 3 }, { days: 2, seconds: 3, milliseconds: 4, microseconds: 5, nanoseconds: 6 }, { hours: 25 }, { hours: 1.5 }, { hours: "x" }, { hours: Infinity }, { hours: NaN }, { foo: 1 }, { hours: 1, foo: 2 }, { hours: "2" }, { hours: -0 }, { milliseconds: 5 }, { milliseconds: 1, microseconds: 2 }, { seconds: 59, milliseconds: 999, microseconds: 999, nanoseconds: 999 }, { minutes: 5, seconds: 0 }, { hours: 0, minutes: 0, seconds: 0 }, { hours: 12345678901 },
  ];
  for (const style of ["long", "short", "narrow", "digital", undefined]) for (const loc of ["en", "en-GB"]) {
    const o = style ? { style } : undefined;
    durs.forEach((d, i) => {
      if (loc === "en-GB" && i > 14) return;
      out("duration.tsv", ["format", L(loc), L(o), L(d), "", attempt(() => DF(loc, o).format(d))]);
      if (loc === "en" && i <= 23) out("duration.tsv", ["parts", L(loc), L(o), L(d), "", attempt(() => parts(DF(loc, o).formatToParts(d)))]);
    });
  }
  const dm = [
    { style: "long", fractionalDigits: 0 }, { style: "long", fractionalDigits: 3 }, { style: "short", fractionalDigits: 2 }, { style: "digital", fractionalDigits: 0 }, { style: "digital", fractionalDigits: 3 }, { style: "digital", fractionalDigits: 9 }, { fractionalDigits: 10 }, { fractionalDigits: -1 }, { fractionalDigits: "x" },
    { style: "digital", hours: "long" }, { style: "digital", hours: "numeric" }, { style: "digital", hours: "2-digit" }, { style: "digital", minutes: "numeric" }, { style: "digital", seconds: "numeric" }, { style: "digital", days: "short" }, { style: "digital", hoursDisplay: "always" }, { style: "digital", secondsDisplay: "auto" },
    { hours: "numeric" }, { hours: "2-digit" }, { minutes: "2-digit" }, { minutes: "numeric" }, { seconds: "numeric" }, { seconds: "2-digit" }, { hours: "short" }, { hours: "narrow" }, { hours: "long", minutes: "short", seconds: "narrow" },
    { style: "short", hours: "numeric", minutes: "2-digit", seconds: "2-digit" }, { style: "long", hours: "numeric" }, { style: "narrow", minutes: "numeric" },
    { daysDisplay: "always" }, { hoursDisplay: "always" }, { minutesDisplay: "always", secondsDisplay: "always" }, { yearsDisplay: "auto" }, { daysDisplay: "bogus" }, { style: "long", daysDisplay: "always", hoursDisplay: "always" }, { style: "narrow", secondsDisplay: "always", millisecondsDisplay: "always" },
    { style: "bogus" }, { hours: "bogus" }, { years: "numeric" }, { days: "2-digit" }, { milliseconds: "numeric" }, { milliseconds: "numeric", microseconds: "numeric", nanoseconds: "numeric" }, { seconds: "numeric", milliseconds: "numeric" }, { numberingSystem: "foo" }, { localeMatcher: "bogus" },
  ];
  const dd = [{ hours: 1, minutes: 2, seconds: 3, milliseconds: 4 }, { days: 1, hours: 2, minutes: 3, seconds: 4 }, { hours: 0, minutes: 0, seconds: 7 }, { seconds: 1, milliseconds: 20, microseconds: 300 }, { minutes: 5 }, {}];
  for (const o of dm) for (const d of dd) if (d === dd[0] || attempt(() => DF("en", o)) !== "!RangeError") out("duration.tsv", ["format", L("en"), L(o), L(d), "", attempt(() => DF("en", o).format(d))]);
  for (const o of dm.slice(0, 20)) out("duration.tsv", ["parts", L("en"), L(o), L(dd[0]), "", attempt(() => parts(DF("en", o).formatToParts(dd[0])))]);
  for (const o of [undefined, { style: "short" }, { style: "narrow" }, { style: "digital" }, { style: "digital", hours: "long" }, { style: "digital", fractionalDigits: 3 }, { style: "long", hours: "numeric" }, { style: "short", minutes: "2-digit", hoursDisplay: "always" }, { fractionalDigits: 2 }, { milliseconds: "numeric" }, { style: "narrow", seconds: "numeric", secondsDisplay: "always" }, { style: "digital", daysDisplay: "always" }, { style: "bogus" }, { minutes: "numeric", seconds: "2-digit" }])
    for (const loc of ["en", "en-GB", undefined, "en-u-nu-latn"]) {
      if (loc !== "en" && o && Object.keys(o).length) continue;
      out("duration.tsv", ["resolved", L(loc), L(o), "", "", json(() => DF(loc, o).resolvedOptions())]);
    }
  for (const d of ["PT1H", 5, null, undefined, "", [], true]) out("duration.tsv", ["format", L("en"), "undefined", L(d), "", attempt(() => DF("en").format(d))]);
}

function collators() {
  const words = [
    ["a", "b"], ["b", "a"], ["a", "a"], ["a", "A"], ["A", "a"], ["a", "B"], ["A", "b"], ["B", "a"], ["apple", "Apple"], ["apple", "apples"], ["Apple", "apple"], ["apple", "banana"], ["Zebra", "apple"], ["zebra", "Apple"], ["", "a"], ["", ""], ["a", ""],
    ["resume", "résumé"], ["resume", "resumé"], ["résumé", "resume"], ["résumé", "résumé"], ["role", "rôle"], ["cote", "côte"], ["cote", "coté"], ["côte", "coté"], ["coté", "côte"], ["cafe", "café"], ["café", "cafe"], ["cafe", "cafes"], ["café", "cafes"], ["Café", "cafe"], ["CAFÉ", "café"],
    ["naive", "naïve"], ["Zürich", "Zurich"], ["Zürich", "Zz"], ["Ångström", "Angstrom"], ["Ångström", "Zebra"], ["ö", "z"], ["o", "ö"], ["ö", "p"], ["æ", "ae"], ["æ", "af"], ["ß", "ss"], ["ß", "st"], ["ø", "o"], ["ø", "p"], ["ł", "l"], ["ł", "m"], ["đ", "d"], ["ı", "i"], ["İ", "i"], ["ñ", "n"], ["ñ", "o"], ["ç", "c"], ["ç", "d"], ["ÿ", "y"], ["ž", "z"], ["Š", "s"], ["ŝ", "s"], ["ő", "o"], ["ĳ", "ij"], ["œ", "oe"],
    ["a1", "a2"], ["a2", "a10"], ["a10", "a2"], ["a02", "a2"], ["a2", "a02"], ["file2", "file10"], ["file10", "file2"], ["file1", "file01"], ["1", "2"], ["10", "9"], ["9", "10"], ["007", "7"], ["1.5", "1.10"], ["1a", "1b"], ["a", "1"], ["1", "a"], ["A", "1"], ["_", "a"], ["_", "1"], ["1", "_"], ["-", "a"], ["a-b", "ab"], ["a-b", "a b"], ["a b", "ab"], ["ab", "a b"], ["a.b", "ab"], ["a_b", "ab"], ["co-op", "coop"], ["co-op", "co op"], ["coop", "co-op"], ["a,b", "ab"], ["a'b", "ab"], ["a’b", "ab"], ["$a", "a"], ["a", "$a"], ["#", "a"], ["@", "#"], [" a", "a"], ["a ", "a"], ["a", " a"], ["!", "?"], ["?", "!"], ["(a)", "a"], ["a", "(a)"], ["\t", " "], ["a­", "a"], ["é", "é"], ["é", "é"], ["a", "ä"], ["ä", "b"], ["Ä", "ä"], ["ä", "Ä"], ["abc", "ABD"], ["ABC", "abd"], ["abc", "ABC"], ["ABC", "abc"], ["aBc", "Abc"], ["Abc", "aBc"], ["Hello World", "hello world"], ["hello world", "hello  world"], ["x", "X"], ["i", "I"], ["æ", "Æ"], ["ö", "Ö"], ["Ö", "ö"],
    ["Ab", "aB"], ["AA", "aa"], ["aa", "Aa"], ["Aa", "aA"], ["a", "á"], ["á", "à"], ["à", "á"], ["â", "ã"], ["ä", "å"], ["e", "ë"], ["ē", "e"], ["ě", "ę"], ["ą", "ć"], ["ć", "č"], ["ĉ", "c"], ["ğ", "g"], ["ģ", "g"], ["ī", "i"], ["ķ", "k"], ["ĺ", "l"], ["ń", "n"], ["ň", "n"], ["ŕ", "r"], ["ś", "s"], ["ş", "s"], ["ť", "t"], ["ů", "u"], ["ű", "u"], ["ŵ", "w"], ["ŷ", "y"], ["ź", "z"], ["ż", "z"],
    ["a b", "a b"], ["a b", "ab"], ["a​b", "ab"], ["ａ", "a"], ["½", "1/2"], ["①", "1"], ["日本", "中国"], ["a", "日本"], ["日本", "a"], ["😀", "a"], ["a", "😀"], ["α", "a"], ["я", "z"],
  ];
  const copts = [undefined, { numeric: true }, { sensitivity: "base" }, { sensitivity: "accent" }, { sensitivity: "case" }, { sensitivity: "variant" }, { ignorePunctuation: true }, { caseFirst: "upper" }, { caseFirst: "lower" }, { caseFirst: "false" }, { usage: "search" }, { usage: "search", sensitivity: "base" }, { numeric: true, sensitivity: "base" }, { numeric: true, caseFirst: "upper" }, { ignorePunctuation: true, sensitivity: "base" }, { sensitivity: "base", caseFirst: "upper" }, { numeric: false }, { collation: "eor" }, { collation: "emoji" }, { collation: "foo" }];
  const sub = (n, k = 0) => words.filter((_, i) => i % n === k);
  const cmp = (loc, o, a, b) => out("collator.tsv", ["compare", L(loc), L(o), L(a), L(b), attempt(() => C(loc, o).compare(a, b))]);
  for (const o of copts) for (const [a, b] of o === undefined ? words : sub(o.numeric || o.sensitivity === "base" || o.ignorePunctuation ? 1 : 3)) cmp("en", o, a, b);
  for (const loc of ["en-GB", "en-US", undefined, ["xx", "en-GB"]]) for (const [a, b] of sub(7)) cmp(loc, undefined, a, b);
  for (const loc of ["en-u-kn-true", "en-u-kn", "en-u-kn-false", "en-u-kf-upper", "en-u-kf-lower", "en-u-kf-false", "en-GB-u-kn", "en-u-co-eor", "en-u-co-emoji", "en-u-co-standard", "en-u-ka-shifted", "en-u-kn-true-kf-upper", "en-u-kc-false", "en-u-ks-level1", "en-u-ks-level2", "en-u-kb"])
    for (const [a, b] of sub(11)) cmp(loc, undefined, a, b);
  for (const [a, b] of sub(9)) {
    cmp("en-u-kn-false", { numeric: true }, a, b);
    cmp("en-u-kn-true", { numeric: false }, a, b);
    cmp("en-u-kf-upper", { caseFirst: "lower" }, a, b);
  }
  for (const o of [{ usage: "foo" }, { sensitivity: "foo" }, { caseFirst: "foo" }, { numeric: "x" }, { ignorePunctuation: "x" }, { localeMatcher: "foo" }, null]) cmp("en", o, "a", "b");
  for (const [a, b] of [[undefined, "a"], ["a", undefined], [undefined, undefined], [null, "null"], [1, 2], [10, 9], [true, "true"], ["undefined", undefined]]) cmp("en", undefined, a, b);
  for (const o of [undefined, { numeric: true }, { sensitivity: "base" }, { usage: "search" }, { caseFirst: "upper" }, { ignorePunctuation: true }, { collation: "eor" }, { collation: "foo" }, { sensitivity: "accent", numeric: true, caseFirst: "lower" }, { usage: "search", sensitivity: "case" }])
    for (const loc of ["en", "en-GB", "en-US", undefined, ["xx", "en-GB"], "en-u-kn-true", "en-u-kf-upper", "en-u-co-eor", "en-u-kn-false", "en-u-ka-shifted"]) {
      if (loc !== "en" && o && Object.keys(o).length) continue;
      out("collator.tsv", ["resolved", L(loc), L(o), "", "", json(() => C(loc, o).resolvedOptions())]);
    }
}

// Per-file byte budgets (about 200 KB in total). Rows are thinned deterministically: all error
// rows, resolved rows and the spec's must-hold rows stay; the others are sampled per group (same
// kind + locales + options), at least one per group, in a stable hash order.
const BUDGET = { "number.tsv": 82000, "plural.tsv": 10000, "relative.tsv": 16000, "list.tsv": 12000, "display.tsv": 30000, "duration.tsv": 20000, "collator.tsv": 32000 };
const MUST = [
  ["format", '"en"', enc({ style: "unit", unit: "bit", unitDisplay: "long", notation: "scientific" }), "10000"], // "1E4 bits"
  ["format", '"en"', enc({ notation: "compact", compactDisplay: "short", minimumSignificantDigits: 3, maximumSignificantDigits: 3, minimumFractionDigits: 2, maximumFractionDigits: 2, roundingPriority: "morePrecision" }), "100000000"], // "100.00M"
];
const size = (r) => Buffer.byteLength(r.join("	")) + 1;
const fnv = (s) => { let h = 2166136261; for (const c of Buffer.from(s)) h = Math.imul(h ^ c, 16777619) >>> 0; return h; };
function thin(rows, budget) {
  const gsize = new Map();
  for (const r of rows) gsize.set(r.slice(0, 3).join("	"), (gsize.get(r.slice(0, 3).join("	")) || 0) + 1);
  const isMust = (r) => (r[5].startsWith("!") && gsize.get(r.slice(0, 3).join("	")) <= 4) || r[0] === "resolved" || MUST.some((m) => m.every((x, i) => r[i] === x));
  const groups = new Map();
  const keep = new Set();
  rows.forEach((r, i) => {
    if (isMust(r)) return keep.add(i);
    const k = r.slice(0, 3).join("	");
    (groups.get(k) || groups.set(k, []).get(k)).push(i);
  });
  for (const g of groups.values()) g.sort((a, b) => fnv(rows[a].join("	")) - fnv(rows[b].join("	")));
  const pick = (p) => {
    const sel = new Set(keep);
    for (const g of groups.values()) g.slice(0, Math.max(1, Math.ceil(g.length * p))).forEach((i) => sel.add(i));
    return sel;
  };
  const bytes = (sel) => [...sel].reduce((n, i) => n + size(rows[i]), 0);
  let lo = 0, hi = 1;
  if (bytes(pick(1)) <= budget) return rows;
  for (let k = 0; k < 20; k++) {
    const mid = (lo + hi) / 2;
    if (bytes(pick(mid)) <= budget) lo = mid; else hi = mid;
  }
  const sel = pick(lo);
  return rows.filter((_, i) => sel.has(i));
}

/** { "number.tsv": rows, "plural.tsv": rows, ... }: rows are arrays of 6 strings (about 200 KB total). */
export function miscFixtures() {
  files = {};
  numbers();
  plurals();
  relatives();
  lists();
  displays();
  durations();
  collators();
  const r = Object.fromEntries(Object.entries(files).map(([n, rows]) => [n, thin(rows, BUDGET[n])]));
  files = {};
  return r;
}

if (process.argv[1] && import.meta.url.endsWith(process.argv[1].replace(/\\/g, "/").split("/").pop())) {
  const f = miscFixtures();
  let total = 0;
  for (const [n, rows] of Object.entries(f)) {
    const bytes = rows.reduce((s, r) => s + Buffer.byteLength(r.join("\t")) + 1, 0);
    total += bytes;
    console.log(n, rows.length, "rows", bytes, "bytes");
  }
  console.log("total", total);
}
