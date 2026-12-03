// ha-fit's stand-in for a native `Intl` (test harness only, docs/js/ha-fit.md): English only,
// UTC only, enough of each constructor that a web app's feature tests (the formatjs
// `shouldPolyfill` checks) find nothing to polyfill and its formatting still works. It prices
// what a built-in Intl leaves on the JS heap (objects, not locale or time-zone data). Not for
// the browser: a native Intl keeps its data in flash.
(function () {
  if (typeof Intl !== 'undefined' && Intl.DateTimeFormat) return;
  var list = function (l) { return l === undefined ? [] : (Array.isArray(l) ? l : [l]).map(String); };
  var supported = function (l) { return list(l); };
  var pad = function (n, w) { n = String(n); while (n.length < w) n = '0' + n; return n; };
  var MONTHS = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August',
    'September', 'October', 'November', 'December'];
  var DAYS = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'];
  var NUMBERING = 'latn';
  function base(options) {
    return Object.assign({ locale: 'en', numberingSystem: NUMBERING }, options);
  }

  // ---- Locale ----
  function Locale(tag, options) {
    if (!(this instanceof Locale)) throw new TypeError('Locale needs new');
    var t = String(tag);
    var p = t.split('-');
    this._tag = t;
    this.baseName = t;
    this.language = p[0];
    this.region = (options && options.region) || p.filter(function (x) { return /^[A-Z]{2}$/.test(x); })[0];
    this.calendar = 'gregory';
    this.hourCycle = (options && options.hourCycle) || undefined;
    this.numberingSystem = NUMBERING;
  }
  Locale.prototype.toString = function () { return this._tag; };
  Locale.prototype.maximize = function () { return this; };
  Locale.prototype.minimize = function () { return this; };
  Locale.prototype.getWeekInfo = function () { return { firstDay: 7, weekend: [6, 7], minimalDays: 1 }; };
  Locale.prototype.getCalendars = function () { return ['gregory']; };
  Locale.prototype.getCollations = function () { return ['default']; };
  Locale.prototype.getHourCycles = function () { return ['h12']; };
  Locale.prototype.getNumberingSystems = function () { return [NUMBERING]; };
  Locale.prototype.getTimeZones = function () { return this.region ? ['UTC'] : undefined; };
  Locale.prototype.getTextInfo = function () { return { direction: 'ltr' }; };
  Object.defineProperty(Locale.prototype, 'weekInfo', { get: function () { return this.getWeekInfo(); } });
  Object.defineProperty(Locale.prototype, 'variants', { get: function () { return undefined; } });
  Object.defineProperty(Locale.prototype, 'textInfo', { get: function () { return this.getTextInfo(); } });

  // ---- NumberFormat ----
  function group(int) {
    return int.replace(/\B(?=(\d{3})+(?!\d))/g, ',');
  }
  function fixed(x, minF, maxF) {
    var s = Math.abs(x).toFixed(maxF);
    if (s.indexOf('e') >= 0) return s;
    var dot = s.indexOf('.');
    if (dot >= 0) {
      var keep = dot + 1 + minF;
      var end = s.length;
      while (end > keep && s[end - 1] === '0') end--;
      s = s.slice(0, end);
      if (s[s.length - 1] === '.') s = s.slice(0, -1);
    }
    return s;
  }
  function significant(x, minS, maxS) {
    if (x === 0) return minS > 1 ? '0.' + pad('', minS - 1) : '0';
    var s = Number(Math.abs(x).toPrecision(maxS)).toString();
    if (s.indexOf('e') >= 0) s = Math.abs(x).toFixed(Math.max(0, maxS - 1 - Math.floor(Math.log10(Math.abs(x)))));
    var digits = s.replace('.', '').replace(/^0+/, '').length;
    if (digits < minS) {
      if (s.indexOf('.') < 0) s += '.';
      s += pad('', minS - digits);
    }
    return s;
  }
  var UNITS = { percent: '%', celsius: '°C', fahrenheit: '°F', second: 'sec', minute: 'min', hour: 'hr', day: 'day', byte: 'byte', kilobyte: 'kB', megabyte: 'MB', gigabyte: 'GB', bit: 'bit' };
  function NumberFormat(locales, options) {
    if (!(this instanceof NumberFormat)) return new NumberFormat(locales, options);
    var o = Object.assign({}, options);
    o.style = o.style || 'decimal';
    o.notation = o.notation || 'standard';
    var cur = o.style === 'currency';
    var defMax = cur ? 2 : o.style === 'percent' ? 0 : 3;
    var defMin = cur ? 2 : 0;
    if (o.minimumFractionDigits !== undefined && o.maximumFractionDigits === undefined) defMax = Math.max(defMax, o.minimumFractionDigits);
    o.minimumFractionDigits = o.minimumFractionDigits !== undefined ? o.minimumFractionDigits : Math.min(defMin, o.maximumFractionDigits !== undefined ? o.maximumFractionDigits : defMin);
    o.maximumFractionDigits = o.maximumFractionDigits !== undefined ? Math.max(o.maximumFractionDigits, o.minimumFractionDigits) : defMax;
    o.useGrouping = o.useGrouping === undefined ? 'auto' : o.useGrouping;
    o.roundingPriority = o.roundingPriority || 'auto';
    this._o = o;
  }
  NumberFormat.prototype._digits = function (x) {
    var o = this._o;
    var sig = o.minimumSignificantDigits !== undefined || o.maximumSignificantDigits !== undefined;
    var frac = fixed(x, o.minimumFractionDigits, o.maximumFractionDigits);
    if (!sig) return frac;
    var s = significant(x, o.minimumSignificantDigits || 1, o.maximumSignificantDigits || 21);
    if (o.roundingPriority === 'morePrecision') return frac.length > s.length ? frac : s;
    if (o.roundingPriority === 'lessPrecision') return frac.length < s.length ? frac : s;
    return s;
  };
  NumberFormat.prototype.formatToParts = function (x) {
    var o = this._o;
    x = Number(x);
    var parts = [];
    var neg = x < 0 || (x === 0 && 1 / x < 0);
    if (o.style === 'percent') x *= 100;
    var suffix = '';
    var exp = null;
    if (!isFinite(x)) {
      parts.push({ type: isNaN(x) ? 'nan' : 'infinity', value: isNaN(x) ? 'NaN' : '∞' });
    } else {
      var v = Math.abs(x);
      if (o.notation === 'scientific' || o.notation === 'engineering') {
        exp = v === 0 ? 0 : Math.floor(Math.log10(v));
        if (o.notation === 'engineering') exp -= ((exp % 3) + 3) % 3;
        v = v / Math.pow(10, exp);
      } else if (o.notation === 'compact') {
        var steps = [[1e12, 'T'], [1e9, 'B'], [1e6, 'M'], [1e3, 'K']];
        for (var i = 0; i < steps.length; i++) {
          if (v >= steps[i][0]) { v = v / steps[i][0]; suffix = steps[i][1]; break; }
        }
      }
      var nf = this;
      var digits;
      if (o.notation === 'compact' && o.minimumSignificantDigits === undefined && o.maximumSignificantDigits === undefined && (options_unset(o))) {
        digits = v < 100 ? Number(v.toPrecision(2)).toString() : Math.round(v).toString();
      } else {
        digits = nf._digits(v);
      }
      var dot = digits.indexOf('.');
      var int = dot >= 0 ? digits.slice(0, dot) : digits;
      var fr = dot >= 0 ? digits.slice(dot + 1) : '';
      var grouped = o.useGrouping === false || o.notation !== 'standard' ? int : group(int);
      var sign = o.signDisplay;
      if (neg && sign !== 'never' && Number(digits) !== 0) parts.push({ type: 'minusSign', value: '-' });
      else if ((sign === 'always' || (sign === 'exceptZero' && Number(digits) !== 0)) && !neg) parts.push({ type: 'plusSign', value: '+' });
      if (o.style === 'currency') parts.push({ type: 'currency', value: o.currency === 'USD' || !o.currency ? '$' : o.currency + ' ' });
      grouped.split(',').forEach(function (g, j) {
        if (j) parts.push({ type: 'group', value: ',' });
        parts.push({ type: 'integer', value: g });
      });
      if (fr) { parts.push({ type: 'decimal', value: '.' }); parts.push({ type: 'fraction', value: fr }); }
      if (exp !== null) { parts.push({ type: 'exponentSeparator', value: 'E' }); parts.push({ type: 'exponentInteger', value: String(exp) }); }
      if (suffix) parts.push({ type: 'compact', value: suffix });
    }
    if (o.style === 'percent') parts.push({ type: 'percentSign', value: '%' });
    if (o.style === 'unit' && o.unit) {
      var long = o.unitDisplay === 'long';
      var name = long ? o.unit.replace(/-per-/, ' per ') + (Math.abs(x) === 1 ? '' : 's') : (UNITS[o.unit] || o.unit);
      parts.push({ type: 'literal', value: o.unitDisplay === 'narrow' ? '' : ' ' });
      parts.push({ type: 'unit', value: name });
    }
    return parts;
  };
  // Compact notation with no digit options: two significant digits below 100 (1.2K), none after.
  function options_unset(o) { return o.maximumFractionDigits === 3 && o.minimumFractionDigits === 0; }
  NumberFormat.prototype.format = function (x) {
    return this.formatToParts(x).map(function (p) { return p.value; }).join('');
  };
  NumberFormat.prototype.formatRange = function (a, b) { return this.format(a) + '–' + this.format(b); };
  NumberFormat.prototype.resolvedOptions = function () { return base(this._o); };
  NumberFormat.supportedLocalesOf = supported;

  // ---- DateTimeFormat (UTC only) ----
  var TIME = ['hour', 'minute', 'second', 'fractionalSecondDigits', 'dayPeriod'];
  var DATE = ['weekday', 'era', 'year', 'month', 'day'];
  function DateTimeFormat(locales, options) {
    if (!(this instanceof DateTimeFormat)) return new DateTimeFormat(locales, options);
    var o = Object.assign({}, options);
    var styled = o.dateStyle || o.timeStyle;
    var explicit = DATE.concat(TIME, ['timeZoneName']).some(function (k) { return o[k] !== undefined; });
    if (styled && explicit) throw new TypeError('dateStyle and timeStyle can not be used with ' + 'other options');
    if (!styled && !explicit) { o.year = 'numeric'; o.month = 'numeric'; o.day = 'numeric'; }
    if (o.dateStyle) {
      var d = { full: { weekday: 'long', month: 'long', day: 'numeric', year: 'numeric' }, long: { month: 'long', day: 'numeric', year: 'numeric' }, medium: { month: 'short', day: 'numeric', year: 'numeric' }, short: { month: 'numeric', day: 'numeric', year: '2-digit' } }[o.dateStyle];
      this._d = d;
    }
    if (o.timeStyle) {
      this._t = { hour: 'numeric', minute: '2-digit' };
      if (o.timeStyle !== 'short') this._t.second = '2-digit';
    }
    if (o.hour12 !== undefined) o.hourCycle = o.hour12 ? 'h12' : 'h23';
    o.hourCycle = o.hourCycle || 'h12';
    o.timeZone = o.timeZone || 'UTC';
    o.calendar = 'gregory';
    this._o = o;
  }
  DateTimeFormat.prototype._fields = function () {
    var o = this._o;
    var f = {};
    if (this._d) Object.assign(f, this._d);
    if (this._t) Object.assign(f, this._t);
    DATE.concat(TIME).forEach(function (k) { if (o[k] !== undefined) f[k] = o[k]; });
    return f;
  };
  DateTimeFormat.prototype.formatToParts = function (date) {
    var t = date === undefined ? new Date() : new Date(typeof date === 'number' ? date : +date);
    if (isNaN(+t)) throw new RangeError('Invalid time value');
    var f = this._fields();
    var o = this._o;
    var parts = [];
    var lit = function (v) { parts.push({ type: 'literal', value: v }); };
    var month = t.getUTCMonth();
    if (f.weekday) {
      var w = DAYS[t.getUTCDay()];
      parts.push({ type: 'weekday', value: f.weekday === 'long' ? w : f.weekday === 'short' ? w.slice(0, 3) : w[0] });
      if (f.month || f.day || f.year || f.hour) lit(', ');
    }
    var textMonth = f.month === 'long' || f.month === 'short' || f.month === 'narrow';
    if (textMonth) {
      var m = MONTHS[month];
      parts.push({ type: 'month', value: f.month === 'long' ? m : f.month === 'short' ? m.slice(0, 3) : m[0] });
      if (f.day) { lit(' '); parts.push({ type: 'day', value: f.day === '2-digit' ? pad(t.getUTCDate(), 2) : String(t.getUTCDate()) }); }
      if (f.year) { lit(f.day ? ', ' : ' '); parts.push({ type: 'year', value: f.year === '2-digit' ? pad(t.getUTCFullYear() % 100, 2) : String(t.getUTCFullYear()) }); }
    } else {
      var seq = [];
      if (f.month) seq.push({ type: 'month', value: f.month === '2-digit' ? pad(month + 1, 2) : String(month + 1) });
      if (f.day) seq.push({ type: 'day', value: f.day === '2-digit' ? pad(t.getUTCDate(), 2) : String(t.getUTCDate()) });
      if (f.year) seq.push({ type: 'year', value: f.year === '2-digit' ? pad(t.getUTCFullYear() % 100, 2) : String(t.getUTCFullYear()) });
      seq.forEach(function (p, i) { if (i) lit('/'); parts.push(p); });
    }
    if (f.hour || f.minute || f.second) {
      if (parts.length) lit(', ');
      var h = t.getUTCHours();
      var cyc = o.hourCycle;
      var twelve = cyc === 'h11' || cyc === 'h12';
      var hv = cyc === 'h11' ? h % 12 : cyc === 'h12' ? (h % 12 || 12) : cyc === 'h24' ? (h || 24) : h;
      var first = true;
      if (f.hour) { parts.push({ type: 'hour', value: f.hour === '2-digit' ? pad(hv, 2) : String(hv) }); first = false; }
      if (f.minute) { if (!first) lit(':'); parts.push({ type: 'minute', value: pad(t.getUTCMinutes(), 2) }); first = false; }
      if (f.second) { if (!first) lit(':'); parts.push({ type: 'second', value: pad(t.getUTCSeconds(), 2) }); }
      if (f.fractionalSecondDigits) { lit('.'); parts.push({ type: 'fractionalSecond', value: pad(t.getUTCMilliseconds(), 3).slice(0, f.fractionalSecondDigits) }); }
      if (twelve && f.hour) { lit(' '); parts.push({ type: 'dayPeriod', value: h < 12 ? 'AM' : 'PM' }); }
    }
    if (o.timeZoneName) { lit(' '); parts.push({ type: 'timeZoneName', value: 'UTC' }); }
    return parts;
  };
  DateTimeFormat.prototype.format = function (date) {
    return this.formatToParts(date).map(function (p) { return p.value; }).join('');
  };
  DateTimeFormat.prototype.formatRange = function (a, b) { return this.format(a) + ' – ' + this.format(b); };
  DateTimeFormat.prototype.formatRangeToParts = function (a, b) {
    return this.formatToParts(a).map(function (p) { return Object.assign({ source: 'startRange' }, p); })
      .concat([{ type: 'literal', value: ' – ', source: 'shared' }])
      .concat(this.formatToParts(b).map(function (p) { return Object.assign({ source: 'endRange' }, p); }));
  };
  DateTimeFormat.prototype.resolvedOptions = function () {
    var o = this._o;
    var r = base({ calendar: 'gregory', timeZone: o.timeZone, hourCycle: o.hourCycle, hour12: o.hourCycle === 'h11' || o.hourCycle === 'h12' });
    ['dateStyle', 'timeStyle'].forEach(function (k) { if (o[k]) r[k] = o[k]; });
    Object.assign(r, this._fields());
    return r;
  };
  DateTimeFormat.supportedLocalesOf = supported;

  // ---- PluralRules ----
  function PluralRules(locales, options) {
    if (!(this instanceof PluralRules)) throw new TypeError('PluralRules needs new');
    this._o = Object.assign({ type: 'cardinal' }, options);
  }
  PluralRules.prototype.select = function (n) {
    n = Number(n);
    var o = this._o;
    if (o.type === 'ordinal') {
      var t = n % 10, h = n % 100;
      return t === 1 && h !== 11 ? 'one' : t === 2 && h !== 12 ? 'two' : t === 3 && h !== 13 ? 'few' : 'other';
    }
    return n === 1 && !(o.minimumFractionDigits > 0) ? 'one' : 'other';
  };
  PluralRules.prototype.resolvedOptions = function () { return base(Object.assign({ pluralCategories: ['one', 'other'] }, this._o)); };
  PluralRules.supportedLocalesOf = supported;

  // ---- RelativeTimeFormat ----
  function RelativeTimeFormat(locales, options) {
    if (!(this instanceof RelativeTimeFormat)) throw new TypeError('RelativeTimeFormat needs new');
    this._o = Object.assign({ numeric: 'always', style: 'long' }, options);
  }
  var NEAR = { day: ['yesterday', 'today', 'tomorrow'], year: ['last year', 'this year', 'next year'], month: ['last month', 'this month', 'next month'], week: ['last week', 'this week', 'next week'], hour: [null, 'this hour', null], minute: [null, 'this minute', null], second: [null, 'now', null] };
  RelativeTimeFormat.prototype.format = function (v, unit) {
    v = Number(v);
    var u = String(unit).replace(/s$/, '');
    if (this._o.numeric === 'auto' && NEAR[u] && Math.abs(v) <= 1 && NEAR[u][v + 1]) return NEAR[u][v + 1];
    var a = Math.abs(v);
    var name = u + (a === 1 ? '' : 's');
    return v < 0 || (v === 0 && 1 / v < 0) ? a + ' ' + name + ' ago' : 'in ' + a + ' ' + name;
  };
  RelativeTimeFormat.prototype.formatToParts = function (v, unit) { return [{ type: 'literal', value: this.format(v, unit) }]; };
  RelativeTimeFormat.prototype.resolvedOptions = function () { return base(this._o); };
  RelativeTimeFormat.supportedLocalesOf = supported;

  // ---- ListFormat ----
  function ListFormat(locales, options) {
    if (!(this instanceof ListFormat)) throw new TypeError('ListFormat needs new');
    this._o = Object.assign({ type: 'conjunction', style: 'long' }, options);
  }
  ListFormat.prototype.format = function (items) {
    var a = Array.from(items, String);
    var word = this._o.type === 'disjunction' ? 'or' : this._o.type === 'unit' ? '' : 'and';
    if (a.length < 2) return a.join('');
    if (!word) return a.join(', ');
    if (a.length === 2) return a[0] + ' ' + word + ' ' + a[1];
    return a.slice(0, -1).join(', ') + ', ' + word + ' ' + a[a.length - 1];
  };
  ListFormat.prototype.formatToParts = function (items) { return [{ type: 'literal', value: this.format(items) }]; };
  ListFormat.prototype.resolvedOptions = function () { return base(this._o); };
  ListFormat.supportedLocalesOf = supported;

  // ---- DisplayNames ----
  var NAMES = {
    region: { CA: 'Canada', US: 'United States', GB: 'United Kingdom', DE: 'Germany', FR: 'France', NL: 'Netherlands' },
    script: { arab: 'Arabic', latn: 'Latin', cyrl: 'Cyrillic' },
    language: { en: 'English', de: 'German', fr: 'French', nl: 'Dutch', es: 'Spanish' },
    currency: { USD: 'US Dollar', EUR: 'Euro', GBP: 'British Pound' },
  };
  function DisplayNames(locales, options) {
    if (!(this instanceof DisplayNames)) throw new TypeError('DisplayNames needs new');
    this._o = Object.assign({ style: 'long', fallback: 'code' }, options);
  }
  DisplayNames.prototype.of = function (code) {
    var t = NAMES[this._o.type] || {};
    var k = String(code);
    return t[k] || t[k.toLowerCase()] || (this._o.fallback === 'none' ? undefined : k);
  };
  DisplayNames.prototype.resolvedOptions = function () { return base(this._o); };
  DisplayNames.supportedLocalesOf = supported;

  // ---- DurationFormat ----
  function DurationFormat(locales, options) {
    if (!(this instanceof DurationFormat)) throw new TypeError('DurationFormat needs new');
    this._o = Object.assign({ style: 'short' }, options);
  }
  var DUR = ['years', 'months', 'weeks', 'days', 'hours', 'minutes', 'seconds', 'milliseconds'];
  DurationFormat.prototype.format = function (d) {
    var o = this._o;
    if (o.style === 'digital') {
      return (d.hours || 0) + ':' + pad(d.minutes || 0, 2) + ':' + pad(d.seconds || 0, 2);
    }
    var out = [];
    DUR.forEach(function (k) {
      var v = d[k];
      if (!v) return;
      var unit = k.replace(/s$/, '');
      out.push(o.style === 'long' ? v + ' ' + unit + (v === 1 ? '' : 's') : v + ' ' + ({ hour: 'hr', minute: 'min', second: 'sec', millisecond: 'ms', year: 'yr', month: 'mth', week: 'wk', day: unit + (v === 1 ? '' : 's') }[unit]));
    });
    return out.join(', ');
  };
  DurationFormat.prototype.formatToParts = function (d) { return [{ type: 'literal', value: this.format(d) }]; };
  DurationFormat.prototype.resolvedOptions = function () { return base(this._o); };
  DurationFormat.supportedLocalesOf = supported;

  var intl = {
    getCanonicalLocales: list,
    supportedValuesOf: function () { return []; },
    Locale: Locale,
    NumberFormat: NumberFormat,
    DateTimeFormat: DateTimeFormat,
    PluralRules: PluralRules,
    RelativeTimeFormat: RelativeTimeFormat,
    ListFormat: ListFormat,
    DisplayNames: DisplayNames,
    DurationFormat: DurationFormat,
  };
  Object.defineProperty(globalThis, 'Intl', { value: intl, writable: true, configurable: true });
  Number.prototype.toLocaleString = function (l, o) { return new NumberFormat(l, o).format(this); };
  Date.prototype.toLocaleDateString = function (l, o) { return new DateTimeFormat(l, o || { year: 'numeric', month: 'numeric', day: 'numeric' }).format(this); };
  Date.prototype.toLocaleTimeString = function (l, o) { return new DateTimeFormat(l, o || { hour: 'numeric', minute: '2-digit', second: '2-digit' }).format(this); };
})();
