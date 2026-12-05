//! The native `Intl` through the real host (ADR 0021, feature `js-intl`): the shapes sites and
//! formatjs probe, the conversions of the bindings (the core's own fixtures cover the
//! formatting), and the heap.

use embedded_browser::Config;

use super::super::HostOptions;
use super::Page;

const SCRIPT: &str = "<p>x</p><script>0</script>";

fn page_in(zone: &str) -> Page {
    let config = Config {
        time_zone: zone.into(),
        ..Config::default()
    };
    Page::with_config(SCRIPT, HostOptions::default(), config)
}

/// A page whose default time zone is UTC.
fn page() -> Page {
    Page::open(SCRIPT)
}

const HELPER: &str = "function t(f){try{var v=f();return typeof v==='string'?v:JSON.stringify(v)}\
                      catch(e){return e.constructor.name+': '+e.message}}\n";

/// A JS string literal for `s`.
fn js_str(s: &str) -> String {
    let mut o = String::from('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// Evaluates each expression (a thrown error becomes `Name: message`, a non-string is JSON) and
/// compares with the expectation.
fn check(p: &mut Page, cases: &[(&str, &str)]) {
    let mut src = String::from(HELPER);
    for (expr, _) in cases {
        src.push_str(&format!("console.log(t(() => eval({})));\n", js_str(expr)));
    }
    let got = p.run(&src);
    assert_eq!(got.len(), cases.len(), "{:?}", p.lines());
    let bad: Vec<String> = cases
        .iter()
        .zip(&got)
        .filter(|((_, want), got)| want != got)
        .map(|((expr, want), got)| {
            format!(
                "{expr}
   want {want:?}
   got  {got:?}"
            )
        })
        .collect();
    assert!(
        bad.is_empty(),
        "{} of {} differ:
{}",
        bad.len(),
        cases.len(),
        bad.join(
            "
"
        )
    );
}

#[test]
fn formatjs_should_polyfill_nothing() {
    let mut p = page();
    p.run(include_str!("formatjs_should_polyfill.js"));
    let got = p.run(
        "var out = [], n = 0;
         for (var k in shouldPolyfill) {
           n++;
           for (var loc of [undefined, 'en', 'en-US', 'en-GB', 'de']) {
             var r;
             try { r = shouldPolyfill[k](loc); } catch (e) { r = 'threw ' + e; }
             if (r) out.push(k + '(' + loc + ') = ' + r);
           }
         }
         console.log(n, JSON.stringify(out));",
    );
    assert_eq!(got, ["9 []"], "{:?}", p.lines());
}

#[test]
fn the_probes_formatjs_makes() {
    let mut p = page();
    check(
        &mut p,
        &[
            (
                "new Intl.DateTimeFormat('en', {hourCycle: 'h11', hour: 'numeric'}).formatToParts(0).map(x => x.type + ':' + x.value).join('|')",
                "hour:0|literal:\u{202f}|dayPeriod:AM",
            ),
            (
                "new Intl.DateTimeFormat('en', {dateStyle: 'short', hour: 'numeric'})",
                "TypeError: Can't set option when dateStyle or timeStyle is used",
            ),
            (
                "new Intl.DateTimeFormat('en', {timeZone: '+0530'}).resolvedOptions().timeZone",
                "+05:30",
            ),
            (
                "new Intl.NumberFormat('en', {style: 'unit', unit: 'bit', unitDisplay: 'long', notation: 'scientific'}).format(1e4)",
                "1E4 bits",
            ),
            (
                "new Intl.NumberFormat('en', {notation: 'compact', minimumSignificantDigits: 3, maximumSignificantDigits: 3, minimumFractionDigits: 2, maximumFractionDigits: 2, roundingPriority: 'morePrecision'}).format(1e8)",
                "100.00M",
            ),
            (
                "new Intl.PluralRules('en', {minimumFractionDigits: 2}).select(1)",
                "other",
            ),
            (
                "new Intl.DisplayNames('en', {type: 'region'}).of('CA')",
                "Canada",
            ),
            (
                "new Intl.DisplayNames('en', {type: 'script'}).of('arab')",
                "Arabic",
            ),
            (
                "typeof Object.getOwnPropertyDescriptor(Intl.Locale.prototype, 'variants').get",
                "function",
            ),
            (
                "['getCalendars', 'getCollations', 'getHourCycles', 'getNumberingSystems', 'getTimeZones', 'getTextInfo', 'getWeekInfo'].map(m => typeof new Intl.Locale('en-US')[m]).join()",
                "function,function,function,function,function,function,function",
            ),
            (
                "Intl.getCanonicalLocales(['en-u-aa-yes', 'en-u-kn-yes', 'en-atom1', 'und-x-private'])",
                "[\"en-u-aa-yes\",\"en-u-kn\",\"en-atom1\",\"und-x-private\"]",
            ),
            (
                "new Intl.Locale('en-atom1').toString() + ' ' + new Intl.Locale('und-x-private')",
                "en-atom1 und-x-private",
            ),
            (
                "new Intl.Locale('en-US-posix').toString()",
                "en-US-u-va-posix",
            ),
            (
                "Intl.NumberFormat.supportedLocalesOf(['es', 'en-US'])",
                "[\"es\",\"en-US\"]",
            ),
            (
                "new Intl.RelativeTimeFormat('en').resolvedOptions().numberingSystem",
                "latn",
            ),
            (
                "new Intl.DateTimeFormat('en').resolvedOptions().timeZone",
                "UTC",
            ),
        ],
    );
}

#[test]
fn the_namespace_and_its_constructors() {
    let mut p = page();
    check(
        &mut p,
        &[
            (
                "typeof Intl + ' ' + String(Intl) + ' ' + Object.keys(Intl).length",
                "object [object Intl] 0",
            ),
            (
                "Object.getOwnPropertyNames(Intl).join()",
                "getCanonicalLocales,supportedValuesOf,DateTimeFormat,NumberFormat,PluralRules,RelativeTimeFormat,ListFormat,DisplayNames,DurationFormat,Collator,Locale",
            ),
            (
                "['DateTimeFormat', 'NumberFormat', 'PluralRules', 'RelativeTimeFormat', 'ListFormat', 'DisplayNames', 'DurationFormat', 'Collator', 'Locale'].map(n => n + ':' + Intl[n].name + Intl[n].length + ':' + Intl[n].prototype[Symbol.toStringTag] + ':' + (Intl[n].prototype.constructor === Intl[n])).join(' ')",
                "DateTimeFormat:DateTimeFormat0:Intl.DateTimeFormat:true NumberFormat:NumberFormat0:Intl.NumberFormat:true PluralRules:PluralRules0:Intl.PluralRules:true RelativeTimeFormat:RelativeTimeFormat0:Intl.RelativeTimeFormat:true ListFormat:ListFormat0:Intl.ListFormat:true DisplayNames:DisplayNames2:Intl.DisplayNames:true DurationFormat:DurationFormat0:Intl.DurationFormat:true Collator:Collator0:Intl.Collator:true Locale:Locale1:Intl.Locale:true",
            ),
            (
                "['DateTimeFormat', 'NumberFormat', 'PluralRules', 'RelativeTimeFormat', 'ListFormat', 'DisplayNames', 'DurationFormat', 'Collator', 'Locale'].map(n => typeof Intl[n].supportedLocalesOf).join()",
                "function,function,function,function,function,function,function,function,undefined",
            ),
            // The legacy constructors work without `new`; the others do not.
            (
                "[Intl.DateTimeFormat(), Intl.NumberFormat(), Intl.Collator()].map(x => x instanceof Intl.DateTimeFormat || x instanceof Intl.NumberFormat || x instanceof Intl.Collator).join()",
                "true,true,true",
            ),
            ("Intl.NumberFormat('en').format(1234.5)", "1,234.5"),
            (
                "Intl.PluralRules('en')",
                "TypeError: must be called with new",
            ),
            ("Intl.Locale('en')", "TypeError: must be called with new"),
            (
                "Intl.DisplayNames('en', {type: 'region'})",
                "TypeError: must be called with new",
            ),
            // A wrong receiver is an illegal invocation.
            (
                "Intl.NumberFormat.prototype.format",
                "TypeError: Illegal invocation",
            ),
            (
                "Intl.PluralRules.prototype.select.call({}, 1)",
                "TypeError: Illegal invocation",
            ),
            (
                "Intl.PluralRules.prototype.select.call(new Intl.NumberFormat(), 1)",
                "TypeError: Illegal invocation",
            ),
            (
                "Intl.Locale.prototype.maximize.call(new Intl.NumberFormat())",
                "TypeError: Illegal invocation",
            ),
            (
                "Object.getOwnPropertyDescriptor(Intl.Locale.prototype, 'language').get.call({})",
                "TypeError: Illegal invocation",
            ),
            // `resolvedOptions` answers a fresh plain object.
            (
                "var f = new Intl.NumberFormat('en'); f.resolvedOptions() !== f.resolvedOptions()",
                "true",
            ),
            (
                "Object.getPrototypeOf(new Intl.PluralRules().resolvedOptions()) === Object.prototype",
                "true",
            ),
            (
                "JSON.stringify(Object.keys(new Intl.PluralRules('en').resolvedOptions()))",
                "[\"locale\",\"type\",\"minimumIntegerDigits\",\"minimumFractionDigits\",\"maximumFractionDigits\",\"pluralCategories\",\"roundingIncrement\",\"roundingMode\",\"roundingPriority\",\"trailingZeroDisplay\"]",
            ),
            (
                "Intl.supportedValuesOf('calendar') + '|' + Intl.supportedValuesOf('numberingSystem') + '|' + Intl.supportedValuesOf('unit').includes('kilometer') + '|' + Intl.supportedValuesOf('currency').includes('EUR')",
                "gregory|latn|true|true",
            ),
            (
                "Intl.supportedValuesOf('bogus')",
                "RangeError: Invalid key : bogus",
            ),
            (
                "Intl.supportedValuesOf('timeZone').includes('Europe/Berlin')",
                "true",
            ),
            (
                "Intl.getCanonicalLocales('EN-us') + '|' + Intl.getCanonicalLocales(undefined).length + '|' + Intl.getCanonicalLocales(['en', 'EN']).length",
                "en-US|0|1",
            ),
            (
                "Intl.getCanonicalLocales('en_US')",
                "RangeError: Incorrect locale information provided: en_US",
            ),
            (
                "Intl.getCanonicalLocales(null)",
                "TypeError: Incorrect locale information provided",
            ),
            (
                "Intl.getCanonicalLocales([1])",
                "TypeError: Incorrect locale information provided",
            ),
            (
                "Intl.getCanonicalLocales({length: 2, 0: 'de', 1: new Intl.Locale('en-gb')})",
                "[\"de\",\"en-GB\"]",
            ),
            (
                "Intl.NumberFormat.supportedLocalesOf('fr-ca') + '|' + Intl.DateTimeFormat.supportedLocalesOf(['xx-ZZ'])",
                "fr-CA|xx-ZZ",
            ),
            (
                "Intl.NumberFormat.supportedLocalesOf('en', {localeMatcher: 'bogus'})",
                "RangeError: Value bogus out of range for Intl options property localeMatcher",
            ),
        ],
    );
}

#[test]
fn date_time_format_uses_the_configured_zone() {
    let mut p = page_in("Europe/Berlin");
    check(
        &mut p,
        &[
            (
                "new Intl.DateTimeFormat().resolvedOptions().timeZone",
                "Europe/Berlin",
            ),
            (
                "new Intl.DateTimeFormat('en', {dateStyle: 'short', timeStyle: 'short'}).format(0)",
                "1/1/70, 1:00 AM",
            ),
            (
                "new Intl.DateTimeFormat('en', {hour: 'numeric', minute: '2-digit', timeZone: 'America/New_York'}).format(0)",
                "7:00 PM",
            ),
            (
                "new Intl.DateTimeFormat('en', {dateStyle: 'full', timeStyle: 'long'}).format(1720000000000)",
                "Wednesday, July 3, 2024 at 11:46:40 AM GMT+2",
            ),
            (
                "new Intl.DateTimeFormat('en-GB', {dateStyle: 'medium', timeStyle: 'short', timeZone: 'UTC'}).format(0)",
                "1 Jan 1970, 00:00",
            ),
            (
                "new Intl.DateTimeFormat('en', {timeZoneName: 'long', hour: 'numeric'}).format(1720000000000)",
                "11 AM Central European Summer Time",
            ),
            (
                "new Date(1720000000000).toLocaleTimeString('en-GB')",
                "11:46:40",
            ),
            (
                "new Date(1720000000000).toLocaleString('en', {timeZone: 'UTC'})",
                "7/3/2024, 9:46:40 AM",
            ),
            (
                "new Date(1720000000000).toLocaleDateString('en', {weekday: 'long', month: 'long', day: 'numeric'})",
                "Wednesday, July 3",
            ),
            (
                "new Date(NaN).toLocaleString() + '|' + new Date(NaN).toLocaleDateString() + '|' + new Date(NaN).toLocaleTimeString()",
                "Invalid Date|Invalid Date|Invalid Date",
            ),
            (
                "Date.prototype.toLocaleString.call({})",
                "TypeError: this is not a Date object.",
            ),
            (
                "Object.keys(Date.prototype).length + Date.prototype.toLocaleString.name + Date.prototype.toLocaleString.length",
                "0toLocaleString0",
            ),
        ],
    );
    // A zone name the board got wrong falls back to UTC.
    let mut q = page_in("Not/AZone");
    check(
        &mut q,
        &[(
            "new Intl.DateTimeFormat().resolvedOptions().timeZone",
            "UTC",
        )],
    );
}

#[test]
fn date_time_format_parts_ranges_and_errors() {
    let mut p = page();
    check(
        &mut p,
        &[
            (
                "var f = new Intl.DateTimeFormat('en', {timeZone: 'UTC'}); f.format(86400000) + '|' + f.format(new Date(0)) + '|' + f.format('0')",
                "1/2/1970|1/1/1970|1/1/1970",
            ),
            // `format` is a getter that answers one bound function.
            (
                "var f = new Intl.DateTimeFormat('en', {timeZone: 'UTC'}); var g = f.format; [f.format === g, g(0), [0, 86400000].map(g).join(), g.length, g.name === ''].join()",
                "true,1/1/1970,1/1/1970,1/2/1970,1,true",
            ),
            (
                "new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).format(Date.now()).length > 0",
                "true",
            ),
            (
                "new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).format(undefined) === new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).format(Date.now())",
                "true",
            ),
            (
                "new Intl.DateTimeFormat().format(NaN)",
                "RangeError: Invalid time value",
            ),
            (
                "new Intl.DateTimeFormat().format(8.64e15 + 1)",
                "RangeError: Invalid time value",
            ),
            (
                "new Intl.DateTimeFormat().format(1n)",
                "TypeError: Cannot convert a BigInt or Symbol value to a number",
            ),
            (
                "JSON.stringify(new Intl.DateTimeFormat('en', {timeZone: 'UTC', hour: 'numeric', minute: 'numeric', hourCycle: 'h23'}).formatToParts(0))",
                "[{\"type\":\"hour\",\"value\":\"00\"},{\"type\":\"literal\",\"value\":\":\"},{\"type\":\"minute\",\"value\":\"00\"}]",
            ),
            (
                "new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).formatRange(0, 86400000 * 3)",
                "1/1/1970\u{2009}\u{2013}\u{2009}1/4/1970",
            ),
            (
                "new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).formatRange(0, 0)",
                "1/1/1970",
            ),
            (
                "new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).formatRangeToParts(0, 0).map(p => p.source).join()",
                "shared,shared,shared,shared,shared",
            ),
            (
                "new Intl.DateTimeFormat('en', {timeZone: 'UTC'}).formatRangeToParts(0, 86400000 * 3).map(p => p.source.slice(0, 2)).join()",
                "st,st,st,st,st,sh,en,en,en,en,en",
            ),
            (
                "new Intl.DateTimeFormat().formatRange(undefined, 1)",
                "TypeError: startDate or endDate is undefined",
            ),
            (
                "new Intl.DateTimeFormat().formatRangeToParts(1)",
                "TypeError: startDate or endDate is undefined",
            ),
            (
                "new Intl.DateTimeFormat('en', {timeZone: 'Mars/Base'})",
                "RangeError: Invalid time zone specified: Mars/Base",
            ),
            (
                "new Intl.DateTimeFormat('en', {dateStyle: 'huge'})",
                "RangeError: Value huge out of range for Intl options property dateStyle",
            ),
            (
                "JSON.stringify(new Intl.DateTimeFormat('en-GB-u-hc-h12', {timeZone: 'UTC', hour: 'numeric'}).resolvedOptions())",
                "{\"locale\":\"en-GB-u-hc-h12\",\"calendar\":\"gregory\",\"numberingSystem\":\"latn\",\"timeZone\":\"UTC\",\"hourCycle\":\"h12\",\"hour12\":true,\"hour\":\"numeric\"}",
            ),
        ],
    );
}

#[test]
fn number_format_arguments_parts_and_ranges() {
    let mut p = page();
    check(
        &mut p,
        &[
            (
                "var f = new Intl.NumberFormat('en'); var g = f.format; [f.format === g, g(1234.5), [1, 1000].map(g).join('|'), g.length].join()",
                "true,1,234.5,1|1,000,1",
            ),
            (
                "new Intl.NumberFormat('en').format(12345678901234567890n)",
                "12,345,678,901,234,567,890",
            ),
            ("new Intl.NumberFormat('en').format('1234.50')", "1,234.5"),
            (
                "new Intl.NumberFormat('en', {minimumFractionDigits: 2}).format('1.005')",
                "1.005",
            ),
            (
                "new Intl.NumberFormat('en').format({valueOf() { return 7 }}) + new Intl.NumberFormat('en').format(new Number(8)) + new Intl.NumberFormat('en').format(new Date(5))",
                "785",
            ),
            ("new Intl.NumberFormat('en').format()", "NaN"),
            (
                "new Intl.NumberFormat('en').format(null) + new Intl.NumberFormat('en').format(true)",
                "01",
            ),
            (
                "new Intl.NumberFormat('en').format(Symbol())",
                "TypeError: Cannot convert a BigInt or Symbol value to a number",
            ),
            (
                "new Intl.NumberFormat('en', {style: 'currency', currency: 'EUR'}).format(-5)",
                "-\u{20ac}5.00",
            ),
            (
                "new Intl.NumberFormat('en-GB', {style: 'currency', currency: 'GBP'}).format(1234.5)",
                "\u{a3}1,234.50",
            ),
            (
                "new Intl.NumberFormat('en', {style: 'currency'})",
                "TypeError: Currency code is required with currency style.",
            ),
            (
                "new Intl.NumberFormat('en', {maximumFractionDigits: 200})",
                "RangeError: maximumFractionDigits value is out of range.",
            ),
            (
                "new Intl.NumberFormat('en', {style: 'bogus'})",
                "RangeError: Value bogus out of range for Intl options property style",
            ),
            (
                "new Intl.NumberFormat('en', {useGrouping: false}).format(12345) + '|' + new Intl.NumberFormat('en', {useGrouping: 'min2'}).format(1234) + '|' + new Intl.NumberFormat('en', {useGrouping: 0}).format(1234) + '|' + new Intl.NumberFormat('en', {useGrouping: 'true'}).resolvedOptions().useGrouping",
                "12345|1234|1234|auto",
            ),
            (
                "JSON.stringify(new Intl.NumberFormat('en', {style: 'percent'}).formatToParts(0.5))",
                "[{\"type\":\"integer\",\"value\":\"50\"},{\"type\":\"percentSign\",\"value\":\"%\"}]",
            ),
            (
                "new Intl.NumberFormat('en').formatRange(1, 5) + '|' + new Intl.NumberFormat('en', {style: 'currency', currency: 'USD'}).formatRange(1, 5) + '|' + new Intl.NumberFormat('en', {maximumFractionDigits: 0}).formatRange(2.9, 3.1)",
                "1\u{2013}5|$1.00 \u{2013} $5.00|~3",
            ),
            (
                "new Intl.NumberFormat('en').formatRangeToParts(1, 5).map(p => p.source).join()",
                "startRange,shared,endRange",
            ),
            (
                "new Intl.NumberFormat('en').formatRange(NaN, 1)",
                "RangeError: Invalid number value: NaN in formatRange",
            ),
            (
                "new Intl.NumberFormat('en').formatRange(1)",
                "TypeError: start or end is undefined",
            ),
            (
                "new Intl.NumberFormat('en').resolvedOptions().locale + new Intl.NumberFormat('fr-FR').resolvedOptions().locale + new Intl.NumberFormat(['de', 'en-GB']).resolvedOptions().locale",
                "enenen-GB",
            ),
            // PluralRules: a BigInt is a TypeError, strings convert.
            (
                "var r = new Intl.PluralRules('en'); [r.select(1), r.select('2'), r.select(0), r.select(1.5)].join()",
                "one,other,other,other",
            ),
            (
                "new Intl.PluralRules('en').select(1n)",
                "TypeError: Cannot convert a BigInt or Symbol value to a number",
            ),
            (
                "var r = new Intl.PluralRules('en', {type: 'ordinal'}); [1, 2, 3, 4, 11, 21, 22].map(n => r.select(n)).join()",
                "one,two,few,other,other,one,two",
            ),
            ("new Intl.PluralRules('en').selectRange(0, 1)", "one"),
            (
                "new Intl.PluralRules('en').selectRange(1)",
                "TypeError: start or end is undefined",
            ),
            (
                "new Intl.PluralRules('en').selectRange(NaN, 1)",
                "RangeError: Invalid number value",
            ),
        ],
    );
}

#[test]
fn the_other_formatters() {
    let mut p = page();
    check(
        &mut p,
        &[
            (
                "var r = new Intl.RelativeTimeFormat('en', {numeric: 'auto'}); [r.format(-1, 'day'), r.format(0, 'day'), r.format(2, 'weeks'), r.format(-3, 'month'), r.format('5', 'second')].join()",
                "yesterday,today,in 2 weeks,3 months ago,in 5 seconds",
            ),
            (
                "JSON.stringify(new Intl.RelativeTimeFormat('en').formatToParts(3, 'day'))",
                "[{\"type\":\"literal\",\"value\":\"in \"},{\"type\":\"integer\",\"value\":\"3\",\"unit\":\"day\"},{\"type\":\"literal\",\"value\":\" days\"}]",
            ),
            (
                "new Intl.RelativeTimeFormat('en').format(1n, 'day')",
                "TypeError: Cannot convert a BigInt or Symbol value to a number",
            ),
            (
                "new Intl.RelativeTimeFormat('en').format(1, 'fortnight')",
                "RangeError: Invalid unit argument for format() 'fortnight'",
            ),
            (
                "new Intl.RelativeTimeFormat('en').format(Infinity, 'day')",
                "RangeError: Value need to be finite number for Intl.RelativeTimeFormat.prototype.format()",
            ),
            (
                "var l = new Intl.ListFormat('en'); [l.format(['a']), l.format(['a', 'b']), l.format(new Set(['x', 'y', 'z'])), l.format(), l.format('ab')].join('|')",
                "a|a and b|x, y, and z||a and b",
            ),
            (
                "new Intl.ListFormat('en', {type: 'disjunction'}).format(['a', 'b', 'c'])",
                "a, b, or c",
            ),
            (
                "new Intl.ListFormat('en-GB').format(['a', 'b', 'c'])",
                "a, b and c",
            ),
            (
                "JSON.stringify(new Intl.ListFormat('en').formatToParts(['a', 'b']))",
                "[{\"type\":\"element\",\"value\":\"a\"},{\"type\":\"literal\",\"value\":\" and \"},{\"type\":\"element\",\"value\":\"b\"}]",
            ),
            (
                "new Intl.ListFormat('en').format([1, 2])",
                "TypeError: Iterable yielded a non-String value",
            ),
            (
                "new Intl.ListFormat('en').format(5)",
                "TypeError: list is not iterable",
            ),
            (
                "new Intl.ListFormat('en').format({})",
                "TypeError: list is not iterable",
            ),
            (
                "var d = new Intl.DisplayNames(['en'], {type: 'language'}); [d.of('fr'), d.of('en-GB'), d.of('zz-ZZ')].join()",
                "French,British English,zz (Unknown Region)",
            ),
            (
                "new Intl.DisplayNames('en', {type: 'region', fallback: 'none'}).of('ZZ')",
                "Unknown Region",
            ),
            (
                "new Intl.DisplayNames('en', {type: 'currency'}).of('usd') + ' ' + new Intl.DisplayNames('en', {type: 'calendar'}).of('gregory') + ' ' + new Intl.DisplayNames('en', {type: 'dateTimeField'}).of('month')",
                "US Dollar Gregorian Calendar month",
            ),
            (
                "new Intl.DisplayNames('en', {type: 'region'}).of('c')",
                "RangeError: Invalid argument: c",
            ),
            (
                "new Intl.DisplayNames('en', {})",
                "TypeError: Required option type is missing.",
            ),
            (
                "new Intl.DisplayNames('en')",
                "TypeError: Required option type is missing.",
            ),
            (
                "new Intl.DisplayNames('en', {type: 'bogus'})",
                "RangeError: Value bogus out of range for Intl options property type",
            ),
            (
                "JSON.stringify(new Intl.DisplayNames('en', {type: 'region'}).resolvedOptions())",
                "{\"locale\":\"en\",\"style\":\"long\",\"type\":\"region\",\"fallback\":\"code\"}",
            ),
            (
                "new Intl.DurationFormat('en').format({hours: 1, minutes: 2, seconds: 3})",
                "1 hr, 2 min, 3 sec",
            ),
            (
                "new Intl.DurationFormat('en', {style: 'digital'}).format({hours: 1, minutes: 2, seconds: 3})",
                "1:02:03",
            ),
            (
                "new Intl.DurationFormat('en', {style: 'long'}).format({days: 2})",
                "2 days",
            ),
            (
                "JSON.stringify(new Intl.DurationFormat('en').formatToParts({minutes: 1}).map(p => p.type + ':' + p.value))",
                "[\"integer:1\",\"literal: \",\"unit:min\"]",
            ),
            (
                "new Intl.DurationFormat('en').format('PT1H')",
                "TypeError: Invalid duration: not an object",
            ),
            (
                "new Intl.DurationFormat('en').format({})",
                "TypeError: Invalid duration: no unit is defined",
            ),
            (
                "new Intl.DurationFormat('en').format({hours: 1.5})",
                "RangeError: Invalid hours value",
            ),
            (
                "new Intl.DurationFormat('en').format({hours: 1, minutes: -1})",
                "RangeError: Invalid duration: mixed signs",
            ),
            ("new Intl.DurationFormat('en').format({hours: '2'})", "2 hr"),
        ],
    );
}

#[test]
fn the_locale_object() {
    let mut p = page();
    check(
        &mut p,
        &[
            (
                "var l = new Intl.Locale('en-Latn-US-u-ca-gregory-hc-h12-kn'); [l.language, l.script, l.region, l.calendar, l.hourCycle, l.numeric, l.baseName, l.toString(), l.collation, l.caseFirst, l.numberingSystem, l.firstDayOfWeek, l.variants].join('|')",
                "en|Latn|US|gregory|h12|true|en-Latn-US|en-Latn-US-u-ca-gregory-hc-h12-kn|||||",
            ),
            (
                "var l = new Intl.Locale('de', {region: 'at', hourCycle: 'h23', numeric: true, caseFirst: 'upper'}); l.toString()",
                "de-AT-u-hc-h23-kf-upper-kn",
            ),
            (
                "var l = new Intl.Locale(new Intl.Locale('fr-ca'), {script: 'latn'}); l.toString()",
                "fr-Latn-CA",
            ),
            (
                "new Intl.Locale('en').maximize().toString() + ' ' + new Intl.Locale('en-Latn-US').minimize()",
                "en-Latn-US en",
            ),
            ("new Intl.Locale('en') instanceof Intl.Locale", "true"),
            (
                "new Intl.Locale('en').maximize() !== new Intl.Locale('en')",
                "true",
            ),
            (
                "JSON.stringify(new Intl.Locale('en-US').getCalendars()) + JSON.stringify(new Intl.Locale('en-US').getNumberingSystems()) + JSON.stringify(new Intl.Locale('en-US').getHourCycles()) + JSON.stringify(new Intl.Locale('en-GB').getHourCycles())",
                "[\"gregory\"][\"latn\"][\"h12\"][\"h23\"]",
            ),
            (
                "new Intl.Locale('en-US').getTimeZones().includes('America/New_York') + ' ' + new Intl.Locale('en').getTimeZones()",
                "true undefined",
            ),
            (
                "JSON.stringify(new Intl.Locale('ar').getTextInfo()) + JSON.stringify(new Intl.Locale('en').getTextInfo())",
                "{\"direction\":\"rtl\"}{\"direction\":\"ltr\"}",
            ),
            (
                "JSON.stringify(new Intl.Locale('en-US').getWeekInfo().weekend) + new Intl.Locale('en-US').getWeekInfo().firstDay + new Intl.Locale('en-GB').getWeekInfo().firstDay",
                "[6,7]71",
            ),
            (
                "new Intl.Locale()",
                "TypeError: First argument to Intl.Locale constructor can't be empty or missing",
            ),
            (
                "new Intl.Locale(5)",
                "TypeError: First argument to Intl.Locale constructor can't be empty or missing",
            ),
            (
                "new Intl.Locale('e')",
                "RangeError: Incorrect locale information provided: e",
            ),
            (
                "new Intl.Locale('en', {region: 'x'})",
                "RangeError: Incorrect locale information provided",
            ),
            (
                "String(new Intl.Locale('en-GB')) + new Intl.NumberFormat(new Intl.Locale('en-GB')).resolvedOptions().locale + new Intl.NumberFormat([new Intl.Locale('en-GB')]).resolvedOptions().locale",
                "en-GBen-GBen-GB",
            ),
        ],
    );
}

#[test]
fn options_are_read_in_order_and_errors_pass_through() {
    let mut p = page();
    check(
        &mut p,
        &[
            // The core asks in the spec's order; a getter sees the order and its error is the page's.
            (
                "var seen = []; var o = new Proxy({}, {get(t, k) { seen.push(k); return undefined; }}); new Intl.NumberFormat('en', o); seen.slice(0, 4).join()",
                "localeMatcher,numberingSystem,style,currency",
            ),
            (
                "new Intl.NumberFormat('en', {get style() { throw new SyntaxError('mine') }})",
                "SyntaxError: mine",
            ),
            (
                "new Intl.DateTimeFormat('en', {get timeZone() { throw new URIError('zone') }})",
                "URIError: zone",
            ),
            (
                "new Intl.NumberFormat('en', {style: Symbol()})",
                "TypeError: cannot convert symbol to string",
            ),
            (
                "new Intl.NumberFormat('en', {maximumFractionDigits: {valueOf() { throw new EvalError('n') }}})",
                "EvalError: n",
            ),
            (
                "new Intl.NumberFormat('en', null)",
                "TypeError: Options must be an object or undefined",
            ),
            (
                "new Intl.NumberFormat('en', 5).resolvedOptions().style + new Intl.NumberFormat('en', 'x').resolvedOptions().style",
                "decimaldecimal",
            ),
            (
                "new Intl.NumberFormat('en', {style: 1})",
                "RangeError: Value 1 out of range for Intl options property style",
            ),
            (
                "new Intl.NumberFormat('en', {minimumFractionDigits: '2'}).format(1)",
                "1.00",
            ),
            (
                "new Intl.NumberFormat('en', {minimumFractionDigits: 2.9}).format(1)",
                "1.00",
            ),
            (
                "new Intl.DateTimeFormat('en', {hour12: 'yes please', hour: 'numeric', timeZone: 'UTC'}).format(0)",
                "12 AM",
            ),
            (
                "new Intl.DateTimeFormat('en', {hour12: 0, hour: 'numeric', timeZone: 'UTC'}).format(0)",
                "00",
            ),
            // The locales argument.
            (
                "new Intl.NumberFormat(undefined).resolvedOptions().locale + new Intl.NumberFormat([]).resolvedOptions().locale",
                "enen",
            ),
            (
                "new Intl.NumberFormat(null)",
                "TypeError: Incorrect locale information provided",
            ),
            (
                "new Intl.NumberFormat([1])",
                "TypeError: Incorrect locale information provided",
            ),
            ("new Intl.NumberFormat(5).resolvedOptions().locale", "en"),
            (
                "new Intl.NumberFormat('en_US')",
                "RangeError: Incorrect locale information provided: en_US",
            ),
            (
                "new Intl.NumberFormat({length: 1, 0: 'en-GB'}).resolvedOptions().locale",
                "en-GB",
            ),
            (
                "new Intl.NumberFormat(['de', 'en-GB', 'en-US']).resolvedOptions().locale",
                "en-GB",
            ),
        ],
    );
}

#[test]
fn to_locale_string_and_locale_compare() {
    let mut p = page();
    check(
        &mut p,
        &[
            ("(1234567.891).toLocaleString()", "1,234,567.891"),
            (
                "(1234567.891).toLocaleString('en-US', {style: 'currency', currency: 'USD'})",
                "$1,234,567.89",
            ),
            ("(0.256).toLocaleString('en', {style: 'percent'})", "26%"),
            (
                "(12345678901234567890n).toLocaleString()",
                "12,345,678,901,234,567,890",
            ),
            (
                "(5n).toLocaleString('en', {minimumFractionDigits: 1})",
                "5.0",
            ),
            ("new Number(1234).toLocaleString()", "1,234"),
            (
                "Number.prototype.toLocaleString.call('1')",
                "TypeError: not a number",
            ),
            (
                "BigInt.prototype.toLocaleString.call(1)",
                "TypeError: not a BigInt",
            ),
            (
                "Object.keys(Number.prototype).length + Number.prototype.toLocaleString.name + Number.prototype.toLocaleString.length",
                "0toLocaleString0",
            ),
            (
                "new Date(0).toLocaleDateString('en-US', {timeZone: 'UTC'}) + '|' + new Date(0).toLocaleTimeString('en-US', {timeZone: 'UTC'}) + '|' + new Date(0).toLocaleString('en-GB', {timeZone: 'UTC'})",
                "1/1/1970|12:00:00 AM|01/01/1970, 00:00:00",
            ),
            (
                "new Date(0).toLocaleDateString('en', {timeStyle: 'short'})",
                "TypeError: Invalid option : timeStyle",
            ),
            (
                "new Date(0).toLocaleTimeString('en', {dateStyle: 'short'})",
                "TypeError: Invalid option : dateStyle",
            ),
            (
                "['b', 'a', 'C', '\u{e4}', 'A'].sort((x, y) => x.localeCompare(y)).join()",
                "a,A,\u{e4},b,C",
            ),
            (
                "'a'.localeCompare('b') + ' ' + 'b'.localeCompare('a') + ' ' + 'a'.localeCompare('a')",
                "-1 1 0",
            ),
            (
                "'a'.localeCompare('A', undefined, {sensitivity: 'base'}) + ' ' + 'a'.localeCompare('A')",
                "0 -1",
            ),
            (
                "'a10'.localeCompare('a9', 'en', {numeric: true}) + ' ' + 'a10'.localeCompare('a9')",
                "1 -1",
            ),
            (
                "String.prototype.localeCompare.call(null, 'a')",
                "TypeError: String.prototype.localeCompare called on null or undefined",
            ),
            (
                "'a'.localeCompare('b', 'en', {sensitivity: 'nope'})",
                "RangeError: Value nope out of range for Intl options property sensitivity",
            ),
            ("'2'.localeCompare(10)", "1"),
            // Collator: a bound `compare`, sortable as is.
            (
                "var c = new Intl.Collator('en'); [c.compare === c.compare, ['b', 'a', 'B'].sort(c.compare).join(), c.compare.length].join('|')",
                "true|a,b,B|2",
            ),
            ("Intl.Collator('en').compare('a', 'b')", "-1"),
            (
                "new Intl.Collator('en').compare('a', Symbol())",
                "TypeError: cannot convert symbol to string",
            ),
            ("new Intl.Collator('en').compare(1n, 2)", "-1"),
            (
                "new Intl.Collator('en', {numeric: true, sensitivity: 'base'}).resolvedOptions().numeric",
                "true",
            ),
        ],
    );
}

#[test]
fn instances_survive_collection_and_cycles() {
    let mut p = page();
    // The bound function and its instance reference each other; neither may leak or vanish.
    let got = p.run(
        "var keep = new Intl.NumberFormat('en').format;
         for (var i = 0; i < 2000; i++) { var f = new Intl.Collator().compare; var g = new Intl.DateTimeFormat().format; }
         console.log(keep(1234));",
    );
    assert_eq!(got, ["1,234"], "{:?}", p.lines());
    let before = p.b.host_mut().stats().unwrap().heap;
    p.run(
        "for (var i = 0; i < 5000; i++) { var f = new Intl.Collator().compare; var g = new Intl.NumberFormat('en', {style: 'currency', currency: 'USD'}).format; g(i); var d = new Intl.DateTimeFormat('en', {dateStyle: 'full'}); d.format(i); d.formatToParts(i); }
         f = g = d = null;",
    );
    let after = p.b.host_mut().stats().unwrap().heap;
    eprintln!("cycles: heap {before} -> {after}");
    // Pages are metered in chunks, so `before` and `after` can each sit a chunk off.
    assert!(after <= before + 2048 + 2 * CHUNK, "{before} -> {after}");
}

/// Compact arenas meter arena pages whole, in chunks of this many bytes, so a heap delta can
/// round up by a chunk.
#[cfg(feature = "js-compact-arena")]
const CHUNK: usize = crate::alloc::pages::CHUNK_PAGES * 4096;
#[cfg(not(feature = "js-compact-arena"))]
const CHUNK: usize = 0;

// ---- the heap ----

/// Every zone `supportedValuesOf` names.
const ALL_ZONES: &str = "var zones = Intl.supportedValuesOf('timeZone');";

#[test]
fn no_heap_per_zone() {
    let mut p = page();
    p.run(ALL_ZONES);
    let zones: usize = p.run("console.log(zones.length)")[0].parse().unwrap();
    assert!(zones >= 340, "{zones} zones");
    let base = p.b.host_mut().stats().unwrap().heap;
    // One formatter, reused: the formatting itself retains nothing.
    p.run(
        "var one = new Intl.DateTimeFormat('en', {timeZone: 'Europe/Berlin', dateStyle: 'full', timeStyle: 'long'});
         for (var i = 0; i < zones.length; i++) { one.format(1720000000000 + i); }
         one = null;",
    );
    let one = p.b.host_mut().stats().unwrap().heap;
    // A formatter for every zone, each used, then dropped; twice. The first round may leave
    // one-time growth (atoms for the zone names, arena slots); the second must leave none, so
    // nothing is kept per zone.
    let round = "var all = zones.map(z => new Intl.DateTimeFormat('en', {timeZone: z, dateStyle: 'full', timeStyle: 'long'}));
         var n = 0; for (var f of all) { n += f.format(1720000000000).length + f.format(1720000000000 + 86400000 * 200).length; }
         console.log(n);";
    let live = p.run(round);
    let alive = p.b.host_mut().stats().unwrap().heap;
    p.run("all = null; f = null;");
    let first = p.b.host_mut().stats().unwrap().heap;
    p.run(round);
    p.run("all = null; f = null;");
    let all = p.b.host_mut().stats().unwrap().heap;
    eprintln!(
        "heap: base {base}, after one formatter {one}, {zones} formatters alive {alive} ({} per formatter), dropped {first}, again {all}; {live:?}",
        (alive - one) / zones
    );
    assert!(
        one <= base + 4096 + CHUNK,
        "one reused formatter: {base} -> {one}"
    );
    assert!(
        first <= one + 8192 + CHUNK,
        "{zones} formatters dropped: {one} -> {first}"
    );
    assert!(
        all <= first + 1024 + CHUNK,
        "second round: {first} -> {all}"
    );
    // A formatter is a small object, not a decoded zone.
    assert!(
        (alive - one) / zones < 1024,
        "{} bytes per formatter",
        (alive - one) / zones
    );
}

#[test]
fn the_install_costs_little() {
    let mut p = page();
    let cost = super::super::intl::install_cost();
    let heap = p.b.host_mut().stats().unwrap().heap;
    eprintln!("Intl install: {cost} bytes of {heap} (page heap at rest)");
    assert!(cost > 0, "not measured");
    assert!(cost < INSTALL_BOUND, "{cost} bytes");
}

/// The install cost measured (14.1 KB on the host, of a 286 KB page heap) plus a margin.
#[cfg(not(feature = "js-compact-arena"))]
const INSTALL_BOUND: usize = 20 * 1024;
/// With compact arenas a small install rounds up further: a partly used page per size class
/// (22.2 KB with pages metered one by one), then chunks (34.6 KB).
#[cfg(feature = "js-compact-arena")]
const INSTALL_BOUND: usize = 20 * 1024 + 2 * CHUNK;

#[test]
fn the_zone_table_is_not_copied() {
    // tz.bin is `include_bytes!`: a static in flash, looked up in place. Its lookups allocate
    // nothing by construction (they return `&'static str` and indices); the crate's counting
    // allocator only sees QuickJS's heap, so the check here is on the table itself.
    let n = crate::intl::tz::names().count();
    assert!(n >= 452, "{n} identifiers");
    let a = crate::intl::tz::lookup("europe/berlin").unwrap().name();
    let b = crate::intl::tz::lookup("Europe/Berlin").unwrap().name();
    assert!(
        std::ptr::eq(a, b),
        "names are slices of the one static table"
    );
}

/// A lone surrogate in a string argument is read as U+FFFD (WTF-16 lossily), never an internal
/// error.
#[test]
fn lone_surrogates_are_replaced_not_thrown() {
    let mut p = page();
    check(
        &mut p,
        &[
            ("'\\ud800'.localeCompare('a')", "1"),
            ("'a'.localeCompare('\\udfff')", "-1"),
            ("new Intl.Collator().compare('\\ud800', '\\ud800')", "0"),
            (
                "new Intl.ListFormat('en').format(['\\ud800']).charCodeAt(0)",
                "65533",
            ),
            ("new Intl.NumberFormat('en').format('\\ud800')", "NaN"),
            (
                "new Intl.DisplayNames('en', {type: 'region'}).of('\\ud800')",
                "RangeError: Invalid argument: \u{fffd}",
            ),
            (
                "new Intl.RelativeTimeFormat('en').format(1, '\\ud800')",
                "RangeError: Invalid unit argument for format() '\u{fffd}'",
            ),
            (
                "Intl.getCanonicalLocales('\\ud800')[0]",
                "RangeError: Incorrect locale information provided: \u{fffd}",
            ),
            (
                "new Intl.Locale('en-\\ud800')",
                "RangeError: Incorrect locale information provided: en-\u{fffd}",
            ),
            (
                "(1).toLocaleString(['\\ud800'])",
                "RangeError: Incorrect locale information provided: \u{fffd}",
            ),
        ],
    );
}

/// Hostile sizes: each finishes at once and fails (or is capped) as documented in
/// docs/js/intl.md, instead of spinning where the watchdog cannot interrupt.
#[test]
fn hostile_sizes_are_capped() {
    let mut p = page();
    let started = std::time::Instant::now();
    check(
        &mut p,
        &[
            // Number strings over the caps read as the JS number.
            (
                "new Intl.NumberFormat('en').format('1'.repeat(1e6))",
                "\u{221e}",
            ),
            (
                "new Intl.NumberFormat('en').format('0x' + 'f'.repeat(1e5))",
                "\u{221e}",
            ),
            (
                "new Intl.NumberFormat('en').formatToParts('1e100000').length",
                "1",
            ),
            // Locale lists: 1000 entries at most.
            (
                "Intl.getCanonicalLocales({length: 4e9})",
                "RangeError: Too many locales (at most 1000)",
            ),
            (
                "Intl.getCanonicalLocales({length: 1001})",
                "RangeError: Too many locales (at most 1000)",
            ),
            ("Intl.getCanonicalLocales({length: 1000}).length", "0"),
            (
                "Intl.getCanonicalLocales(Array.from({length: 1000}, (_, i) => 'en-u-x' + i.toString(36).padStart(3, '0')).slice(0, 2))",
                "[\"en-u-x000\",\"en-u-x001\"]",
            ),
            // Tags: 255 characters at most.
            (
                "Intl.getCanonicalLocales('en-' + 'a'.repeat(300)).length",
                "RangeError: Incorrect locale information provided: en-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa...",
            ),
            (
                "new Intl.DisplayNames('en', {type: 'language'}).of('en-' + 'a'.repeat(1e6)).length",
                "RangeError: Incorrect locale information provided: en-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa...",
            ),
            (
                "new Intl.DisplayNames('en', {type: 'region'}).of('a'.repeat(1e6)).length",
                "RangeError: Invalid argument: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa...",
            ),
            // Lists: 100000 items at most.
            (
                "new Intl.ListFormat('en').format(Array(100000).fill('x')).length",
                "300002",
            ),
            (
                "new Intl.ListFormat('en').format(Array(100001).fill('x')).length",
                "RangeError: Too many list items (at most 100000)",
            ),
            (
                "new Intl.ListFormat('en').format('x'.repeat(100001)).length",
                "RangeError: Too many list items (at most 100000)",
            ),
            (
                "new Intl.ListFormat('en').formatToParts(['a', 'b', 'c']).map(p => p.value).join('|')",
                "a|, |b|, and |c",
            ),
            ("'a'.repeat(1e6).localeCompare('a'.repeat(1e6) + 'b')", "-1"),
        ],
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
}

/// Differences from Node found by review, each with Node 25's answer.
#[test]
fn formatting_matches_node_in_the_reviewed_corners() {
    let mut p = page();
    check(
        &mut p,
        &[
            (
                "new Intl.DateTimeFormat('en', {weekday: 'short', hour: 'numeric', timeZoneName: 'short', timeZone: 'UTC'}).format(0)",
                "Thu, 12 AM UTC",
            ),
            (
                "new Intl.DateTimeFormat('en', {era: 'short', minute: 'numeric', second: 'numeric', timeZone: 'UTC'}).format(0)",
                "AD, 00:00",
            ),
            (
                "new Intl.DateTimeFormat('en-GB', {hour: 'numeric', minute: '2-digit', timeZone: 'UTC'}).format(300000)",
                "0:05",
            ),
            (
                "new Intl.DateTimeFormat('en-GB', {hour: 'numeric', minute: 'numeric', timeZone: 'UTC'}).format(300000)",
                "00:05",
            ),
            ("'\\ufb01'.localeCompare('fi')", "1"),
            ("'a\\ufb01b'.localeCompare('afib')", "1"),
            ("'\\ufb01'.localeCompare('fj')", "-1"),
            ("'\\ufb01'.localeCompare('fh')", "1"),
            ("'\\ufb01'.localeCompare('FI')", "-1"),
        ],
    );
}

/// `formatRange` with 2-digit fields: Node's ICU shows a 12-hour hour without the leading zero
/// at both ends (`format` keeps it), and a 24-hour one with it.
#[test]
fn range_formatting_with_two_digit_fields_matches_node() {
    let dash = "\u{2009}\u{2013}\u{2009}";
    let cases = [
        (
            "{hour: '2-digit', minute: '2-digit'}",
            "0, 600000",
            format!("12:00{dash}12:10 AM"),
        ),
        (
            "{hour: '2-digit', minute: '2-digit'}",
            "0, 7200000",
            format!("12:00{dash}2:00 AM"),
        ),
        ("{hour: '2-digit'}", "0, 7200000", format!("12{dash}2 AM")),
        (
            "{hour: '2-digit', minute: '2-digit'}",
            "7200000, 18000000",
            format!("2:00{dash}5:00 AM"),
        ),
        (
            "{hour: '2-digit', minute: '2-digit'}",
            "46800000, 54000000",
            format!("1:00{dash}3:00 PM"),
        ),
        (
            "{hour: '2-digit', minute: '2-digit', second: '2-digit'}",
            "7200000, 18000000",
            format!("2:00:00 AM{dash}5:00:00 AM"),
        ),
        (
            "{hour: '2-digit', minute: '2-digit', hour12: false}",
            "0, 600000",
            format!("00:00{dash}00:10"),
        ),
        (
            "{year: '2-digit', month: '2-digit', day: '2-digit'}",
            "0, 259200000",
            format!("1/1/70{dash}1/4/70"),
        ),
    ];
    let exprs: Vec<String> = cases
        .iter()
        .map(|(o, r, _)| {
            format!("new Intl.DateTimeFormat('en', Object.assign({{timeZone: 'UTC'}}, {o})).formatRange({r})")
        })
        .collect();
    let rows: Vec<(&str, &str)> = exprs
        .iter()
        .zip(&cases)
        .map(|(e, (_, _, w))| (e.as_str(), w.as_str()))
        .collect();
    check(&mut page(), &rows);
}

/// Weekday, era and en-GB hour corners, answers from Node 25.
#[test]
fn time_pattern_corners_match_node() {
    check(
        &mut page(),
        &[
            (
                "new Intl.DateTimeFormat('en', {weekday: 'short', hour: 'numeric', timeZone: 'UTC'}).format(0)",
                "Thu 12 AM",
            ),
            (
                "new Intl.DateTimeFormat('en', {weekday: 'short', hour: 'numeric', timeZoneName: 'short', timeZone: 'UTC'}).format(0)",
                "Thu, 12 AM UTC",
            ),
            (
                "new Intl.DateTimeFormat('en', {weekday: 'short', hour: 'numeric', minute: 'numeric', timeZoneName: 'short', timeZone: 'UTC'}).format(0)",
                "Thu, 12:00 AM UTC",
            ),
            (
                "new Intl.DateTimeFormat('en', {weekday: 'long', hour: 'numeric', timeZoneName: 'long', timeZone: 'UTC'}).format(0)",
                "Thursday, 12 AM Coordinated Universal Time",
            ),
            (
                "new Intl.DateTimeFormat('en', {weekday: 'short', hour: 'numeric', minute: 'numeric', timeZone: 'UTC'}).format(0)",
                "Thu 12:00 AM",
            ),
            (
                "new Intl.DateTimeFormat('en', {day: 'numeric', hour: 'numeric', timeZoneName: 'short', timeZone: 'UTC'}).format(0)",
                "1, 12 AM UTC",
            ),
            (
                "new Intl.DateTimeFormat('en', {month: 'short', hour: 'numeric', timeZoneName: 'short', timeZone: 'UTC'}).format(0)",
                "Jan, 12 AM UTC",
            ),
            (
                "new Intl.DateTimeFormat('en', {era: 'short', minute: 'numeric', timeZone: 'UTC'}).format(0)",
                "AD, 0",
            ),
            (
                "new Intl.DateTimeFormat('en', {era: 'short', second: 'numeric', timeZone: 'UTC'}).format(0)",
                "AD, 0",
            ),
            (
                "new Intl.DateTimeFormat('en', {era: 'short', minute: 'numeric', second: 'numeric', timeZone: 'UTC'}).format(0)",
                "AD, 00:00",
            ),
            (
                "new Intl.DateTimeFormat('en', {era: 'short', hour: 'numeric', timeZone: 'UTC'}).format(0)",
                "AD, 12 AM",
            ),
            (
                "new Intl.DateTimeFormat('en', {era: 'short', hour: 'numeric', minute: 'numeric', timeZone: 'UTC'}).format(0)",
                "AD, 12:00 AM",
            ),
            (
                "new Intl.DateTimeFormat('en', {era: 'short', timeZoneName: 'short', timeZone: 'UTC'}).format(0)",
                "1/1/1970 AD, UTC",
            ),
            (
                "new Intl.DateTimeFormat('en', {era: 'long', minute: '2-digit', second: '2-digit', timeZone: 'UTC'}).format(0)",
                "Anno Domini, 00:00",
            ),
            (
                "new Intl.DateTimeFormat('en-GB', {hour: 'numeric', minute: '2-digit', timeZone: 'UTC'}).format(300000)",
                "0:05",
            ),
            (
                "new Intl.DateTimeFormat('en-GB', {hour: 'numeric', minute: 'numeric', timeZone: 'UTC'}).format(300000)",
                "00:05",
            ),
            (
                "new Intl.DateTimeFormat('en-GB', {hour: '2-digit', minute: '2-digit', timeZone: 'UTC'}).format(300000)",
                "00:05",
            ),
            (
                "new Intl.DateTimeFormat('en-GB', {hour: 'numeric', minute: '2-digit', timeZone: 'UTC'}).format(46800000)",
                "13:00",
            ),
            (
                "new Intl.DateTimeFormat('en-GB', {hour: 'numeric', timeZone: 'UTC'}).format(300000)",
                "00",
            ),
            (
                "new Intl.DateTimeFormat('en-GB', {hour: 'numeric', minute: '2-digit', second: '2-digit', timeZone: 'UTC'}).format(300000)",
                "0:05:00",
            ),
            (
                "new Intl.DateTimeFormat('en-GB', {hour: 'numeric', minute: '2-digit', hour12: true, timeZone: 'UTC'}).format(300000)",
                "12:05 am",
            ),
            (
                "new Intl.DateTimeFormat('en', {hour: 'numeric', minute: '2-digit', hourCycle: 'h23', timeZone: 'UTC'}).format(300000)",
                "00:05",
            ),
            (
                "new Intl.DateTimeFormat('en', {hour: 'numeric', minute: 'numeric', hour12: false, timeZone: 'UTC'}).format(300000)",
                "00:05",
            ),
            (
                "new Intl.DateTimeFormat('en-GB', {hour: 'numeric', minute: '2-digit', hourCycle: 'h23', timeZone: 'UTC'}).format(300000)",
                "0:05",
            ),
            (
                "new Intl.DateTimeFormat('en-GB', {hour: 'numeric', minute: '2-digit', hourCycle: 'h24', timeZone: 'UTC'}).format(300000)",
                "24:05",
            ),
            (
                "new Intl.DateTimeFormat('en-GB', {hour: 'numeric', minute: '2-digit', hour12: false, timeZone: 'UTC'}).format(300000)",
                "0:05",
            ),
        ],
    );
}
