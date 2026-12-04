// formatjs's should-polyfill tests, verbatim except: imports and exports removed, each
// package's generated `supportedLocales` list cut to ["en"], and `match` (from
// @formatjs/intl-localematcher) stubbed to return its first locale, so a truthy result means
// "would load the polyfill". From the npm packages named per section. formatjs: Copyright (c)
// FormatJS, MIT licence (https://github.com/formatjs/formatjs/blob/main/LICENSE.md).
// The test calls every shouldPolyfill and expects a falsy result (docs/adr/0021).
function match(requested) { return requested[0]; }
var shouldPolyfill = {};

// ---- @formatjs/intl-datetimeformat 8.2.2 ----
shouldPolyfill['datetimeformat'] = (function () {
Number.isInteger;
Number.isFinite;
Number.isSafeInteger;
const arrayApply = Reflect.apply;
const every = Array.prototype.every;
Array.prototype.some;
function arrayEvery(values, predicate) {
	return arrayApply(every, values, [predicate]);
}
Array.prototype.includes;
Array.prototype.indexOf;

const supportedLocales = ["en"];
// packages/intl-datetimeformat/should-polyfill.ts
function supportsDateStyle() {
	return !!new Intl.DateTimeFormat(void 0, { dateStyle: "short" }).resolvedOptions().dateStyle;
}
function supportsTimeZoneIdentifiers() {
	return arrayEvery([["+0530", "+05:30"]], (probe) => new Intl.DateTimeFormat("en", { timeZone: probe[0] }).resolvedOptions().timeZone === probe[1]);
}
/**
* https://bugs.chromium.org/p/chromium/issues/detail?id=865351
*/
function hasChromeLt71Bug() {
	return new Intl.DateTimeFormat("en", {
		hourCycle: "h11",
		hour: "numeric"
	}).formatToParts(0)[2].type !== "dayPeriod";
}
/**
* Node 14's version of Intl.DateTimeFormat does not throw
* when dateStyle/timeStyle is used with other options.
* This was fixed in newer V8 versions
*/
function hasUnthrownDateTimeStyleBug() {
	try {
		return !!new Intl.DateTimeFormat("en", {
			dateStyle: "short",
			hour: "numeric"
		}).format(/* @__PURE__ */ new Date(0));
	} catch {
		return false;
	}
}
function supportedLocalesOf(locale) {
	if (!locale) return true;
	const locales = Array.isArray(locale) ? locale : [locale];
	return Intl.DateTimeFormat.supportedLocalesOf(locales).length === locales.length;
}
function hasRequiredMethods() {
	const Constructor = Intl.DateTimeFormat;
	const prototype = Constructor?.prototype;
	return typeof Constructor === "function" && typeof Constructor.supportedLocalesOf === "function" && typeof prototype?.formatRange === "function" && typeof prototype?.formatRangeToParts === "function" && typeof prototype?.formatToParts === "function";
}
function shouldPolyfill(locale = "en") {
	try {
		if (typeof Intl !== "undefined" && hasRequiredMethods() && !hasChromeLt71Bug() && !hasUnthrownDateTimeStyleBug() && supportsDateStyle() && supportsTimeZoneIdentifiers() && supportedLocalesOf(locale)) return void 0;
	} catch {}
	return locale ? match([locale], supportedLocales, "en") : void 0;
}
return shouldPolyfill;
})();

// ---- @formatjs/intl-displaynames 8.0.5 ----
shouldPolyfill['displaynames'] = (function () {
const supportedLocales = ["en"];
// packages/intl-displaynames/should-polyfill.ts
/**
* https://bugs.chromium.org/p/chromium/issues/detail?id=1097432
*/
function hasMissingICUBug() {
	const DisplayNames = Intl.DisplayNames;
	if (DisplayNames && !DisplayNames.polyfilled) return new DisplayNames(["en"], { type: "region" }).of("CA") === "CA";
	return false;
}
/**
* https://bugs.chromium.org/p/chromium/issues/detail?id=1176979
* https://github.com/formatjs/formatjs/issues/5889
*
* Tests if the implementation properly canonicalizes script codes per ECMA-402 spec.
* The spec requires CanonicalCodeForDisplayNames to convert lowercase 'arab' to title-case 'Arab'
* before lookup. This test uses lowercase input to verify canonicalization happens.
*
* - Correct implementations: canonicalize 'arab' → 'Arab', look up → return 'Arabic'
* - Buggy implementations (old Node.js): don't canonicalize, look up 'arab' literally → return 'arab'
*
* See ECMA-402 section 12.5.1: CanonicalCodeForDisplayNames
*/
function hasScriptBug() {
	const DisplayNames = Intl.DisplayNames;
	if (DisplayNames && !DisplayNames.polyfilled) return new DisplayNames(["en"], { type: "script" }).of("arab") !== "Arabic";
	return false;
}
function supportedLocalesOf(locale) {
	if (!locale) return true;
	const locales = Array.isArray(locale) ? locale : [locale];
	return Intl.DisplayNames.supportedLocalesOf(locales).length === locales.length;
}
function _shouldPolyfillWithoutLocale() {
	return typeof Intl === "undefined" || typeof Intl.DisplayNames !== "function" || hasMissingICUBug() || hasScriptBug();
}
function shouldPolyfill(locale = "en") {
	try {
		if (!_shouldPolyfillWithoutLocale() && supportedLocalesOf(locale)) return void 0;
	} catch {}
	try {
		return match([locale], supportedLocales, "en");
	} catch {
		return true;
	}
}
return shouldPolyfill;
})();

// ---- @formatjs/intl-durationformat 0.13.2 ----
shouldPolyfill['durationformat'] = (function () {
// packages/intl-durationformat/should-polyfill.ts
function shouldPolyfill() {
	return typeof Intl === "undefined" || typeof Reflect.get(Intl, "DurationFormat") !== "function";
}
return shouldPolyfill;
})();

// ---- @formatjs/intl-getcanonicallocales 3.4.2 ----
shouldPolyfill['getcanonicallocales'] = (function () {
// packages/intl-getcanonicallocales/should-polyfill.ts
function shouldPolyfill() {
	if (typeof Intl === "undefined" || typeof Intl.getCanonicalLocales !== "function") return true;
	try {
		const canonicalize = Intl.getCanonicalLocales;
		return canonicalize("und-x-private")[0] !== "und-x-private" || canonicalize("en-u-aa-yes")[0] !== "en-u-aa-yes" || canonicalize("en-u-kn-yes")[0] !== "en-u-kn" || canonicalize("en-atom1")[0] !== "en-atom1";
	} catch {
		return true;
	}
}
return shouldPolyfill;
})();

// ---- @formatjs/intl-listformat 9.1.2 ----
shouldPolyfill['listformat'] = (function () {
const supportedLocales = ["en"];
// packages/intl-listformat/should-polyfill.ts
function supportedLocalesOf(locale) {
	if (!locale) return true;
	const locales = Array.isArray(locale) ? locale : [locale];
	return Intl.ListFormat.supportedLocalesOf(locales).length === locales.length;
}
function shouldPolyfill(locale = "en") {
	try {
		if (typeof Intl !== "undefined" && typeof Intl.ListFormat === "function" && typeof Intl.ListFormat.supportedLocalesOf === "function" && supportedLocalesOf(locale)) return void 0;
	} catch {}
	return locale ? match([locale], supportedLocales, "en") : void 0;
}
return shouldPolyfill;
})();

// ---- @formatjs/intl-locale 5.5.2 ----
shouldPolyfill['locale'] = (function () {
// packages/intl-locale/should-polyfill.ts
/**
* https://bugs.chromium.org/p/v8/issues/detail?id=10682
*/
function hasLocaleCanonicalizationBug() {
	try {
		const Locale = Intl.Locale;
		return new Locale("und-x-private").toString() !== "und-x-private" || new Locale("en-atom1").toString() !== "en-atom1";
	} catch {
		return true;
	}
}
/**
* Check if Intl.Locale is missing the variants property.
* This property was added to ECMA-402 via PR #960.
* https://github.com/tc39/ecma402/pull/960
* https://github.com/tc39/ecma402/issues/900
*/
function hasVariantsProperty() {
	try {
		const locale = new Intl.Locale("en-US-posix");
		const descriptor = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(locale), "variants");
		return descriptor !== void 0 && typeof descriptor.get === "function";
	} catch {
		return false;
	}
}
/**
* Check if Intl.Locale is missing critical methods from the Intl Locale Info proposal.
* Firefox has an incomplete implementation that lacks getWeekInfo() and other methods.
* https://github.com/formatjs/formatjs/issues/5112
* https://bugzilla.mozilla.org/show_bug.cgi?id=1693576
*/
function hasIncompleteLocaleInfo() {
	try {
		const locale = new Intl.Locale("en-US");
		if (typeof locale.getWeekInfo !== "function") return true;
		if (typeof locale.getCalendars !== "function" || typeof locale.getCollations !== "function" || typeof locale.getHourCycles !== "function" || typeof locale.getNumberingSystems !== "function" || typeof locale.getTimeZones !== "function" || typeof locale.getTextInfo !== "function") return true;
		return false;
	} catch {
		return true;
	}
}
function shouldPolyfill() {
	return typeof Intl === "undefined" || !("Locale" in Intl) || hasLocaleCanonicalizationBug() || hasIncompleteLocaleInfo() || !hasVariantsProperty();
}
return shouldPolyfill;
})();

// ---- @formatjs/intl-numberformat 10.2.0 ----
shouldPolyfill['numberformat'] = (function () {
const supportedLocales = ["en"];
// packages/intl-numberformat/should-polyfill.ts
/**
* Check if this is old Node that only supports en
* @returns
*/
function onlySupportsEn() {
	return !Intl.NumberFormat.polyfilled && !Intl.NumberFormat.supportedLocalesOf(["es"]).length;
}
/**
* Check if Intl.NumberFormat is ES2020 compatible.
* Caveat: we are not checking `toLocaleString`.
*
* @public
* @param unit unit to check
*/
function supportsES2020() {
	return new Intl.NumberFormat("en", {
		style: "unit",
		unit: "bit",
		unitDisplay: "long",
		notation: "scientific"
	}).format(1e4) === "1E4 bits";
}
/**
* Check if Intl.NumberFormat is ES2020 compatible.
* Caveat: we are not checking `toLocaleString`.
*
* @public
* @param unit unit to check
*/
function supportsES2023() {
	return new Intl.NumberFormat("en", {
		notation: "compact",
		minimumSignificantDigits: 3,
		maximumSignificantDigits: 3,
		minimumFractionDigits: 2,
		maximumFractionDigits: 2,
		roundingPriority: "morePrecision"
	}).format(1e8) === "100.00M";
}
function supportsSourcePrecision() {
	const keep = new Intl.NumberFormat("en");
	const strip = new Intl.NumberFormat("en", { trailingZeroDisplay: "stripToMinimum" });
	return keep.format("1.00") === "1.00" && keep.format(1) === "1" && strip.format("1.00") === "1";
}
function supportsRangeAndParts() {
	const prototype = Intl.NumberFormat.prototype;
	return typeof prototype?.formatRange === "function" && typeof prototype?.formatRangeToParts === "function" && typeof prototype?.formatToParts === "function";
}
function supportedLocalesOf(locale) {
	if (!locale) return true;
	const locales = Array.isArray(locale) ? locale : [locale];
	return Intl.NumberFormat.supportedLocalesOf(locales).length === locales.length;
}
function shouldPolyfill(locale = "en", options) {
	try {
		if (typeof Intl !== "undefined" && typeof Intl.NumberFormat === "function" && typeof Intl.NumberFormat.supportedLocalesOf === "function" && supportsES2020() && supportsES2023() && supportsRangeAndParts() && (!options?.stage3 || supportsSourcePrecision()) && !onlySupportsEn() && supportedLocalesOf(locale)) return void 0;
	} catch {}
	return locale ? match([locale], supportedLocales, "en") : void 0;
}
return shouldPolyfill;
})();

// ---- @formatjs/intl-pluralrules 7.2.0 ----
shouldPolyfill['pluralrules'] = (function () {
const supportedLocales = ["en"];
// packages/intl-pluralrules/should-polyfill.ts
function supportedLocalesOf(locale) {
	if (!locale) return true;
	const locales = Array.isArray(locale) ? locale : [locale];
	return Intl.PluralRules.supportedLocalesOf(locales).length === locales.length;
}
function supportsSourcePrecision() {
	const keep = new Intl.PluralRules("en");
	const strip = new Intl.PluralRules("en", { trailingZeroDisplay: "stripToMinimum" });
	return keep.select("1.0") === "other" && keep.select(1) === "one" && strip.select("1.0") === "one";
}
function shouldPolyfill(locale = "en", options) {
	try {
		if (typeof Intl !== "undefined" && typeof Intl.PluralRules === "function" && typeof Intl.PluralRules.supportedLocalesOf === "function" && (!options?.stage3 || supportsSourcePrecision()) && new Intl.PluralRules("en", { minimumFractionDigits: 2 }).select(1) !== "one" && supportedLocalesOf(locale)) return void 0;
	} catch {}
	return locale ? match([locale], supportedLocales, "en") : void 0;
}
return shouldPolyfill;
})();

// ---- @formatjs/intl-relativetimeformat 13.0.5 ----
shouldPolyfill['relativetimeformat'] = (function () {
const supportedLocales = ["en"];
// packages/intl-relativetimeformat/should-polyfill.ts
function supportedLocalesOf(locale) {
	if (!locale) return true;
	const locales = Array.isArray(locale) ? locale : [locale];
	return Intl.RelativeTimeFormat.supportedLocalesOf(locales).length === locales.length;
}
function hasResolvedOptionsNumberingSystem(locale) {
	return "numberingSystem" in new Intl.RelativeTimeFormat(locale || "en", { numeric: "auto" }).resolvedOptions();
}
function shouldPolyfill(locale = "en") {
	try {
		if (typeof Intl !== "undefined" && typeof Intl.RelativeTimeFormat === "function" && typeof Intl.RelativeTimeFormat.supportedLocalesOf === "function" && supportedLocalesOf(locale) && hasResolvedOptionsNumberingSystem(locale)) return void 0;
	} catch {}
	return match([locale], supportedLocales, "en");
}
return shouldPolyfill;
})();
