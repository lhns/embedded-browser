// Test-only Intl shim for the HA heap measurement (docs/js/ha-stock-real-host.md). Loaded by the
// test instance's index.html before HA's scripts. English only, UTC only, enough to pass the
// feature tests of HA's intl-polyfill and to format plausibly. Not part of the browser.
// window.__shimDtfOnly = true before this script: install DateTimeFormat only.
// Measurement only, for a test instance (docs/js/ha-stock-real-host.md, Intl section).
(function () {
  var g = globalThis, I = g.Intl || (g.Intl = {});
  var zones = g.__shimZones = {};
  var only = location.search.indexOf('shim=dtf') >= 0 || g.__shimDtfOnly;
  function sup(l) { l = l == null ? [] : Array.isArray(l) ? l : [l]; return l.map(String); }
  function cls(name, ctor, proto) {
    ctor.prototype = proto; proto.constructor = ctor;
    ctor.supportedLocalesOf = function (l) { return sup(l); };
    I[name] = ctor;
  }
  var MON = ['January','February','March','April','May','June','July','August','September','October','November','December'];
  var DAY = ['Sunday','Monday','Tuesday','Wednesday','Thursday','Friday','Saturday'];
  function pad(n, w) { n = String(n); while (n.length < w) n = '0' + n; return n; }

  // ---- DateTimeFormat
  function DTF(loc, o) {
    if (!(this instanceof DTF)) return new DTF(loc, o);
    o = Object.assign({}, o || {});
    if ((o.dateStyle || o.timeStyle) && (o.hour || o.minute || o.year || o.month || o.day || o.weekday || o.second))
      throw new TypeError("Can't set option with dateStyle/timeStyle");
    var tz = o.timeZone || 'UTC';
    zones[tz] = (zones[tz] || 0) + 1;
    if (!o.dateStyle && !o.timeStyle && !o.year && !o.month && !o.day && !o.weekday && !o.hour && !o.minute && !o.second) {
      o.year = 'numeric'; o.month = 'numeric'; o.day = 'numeric';
    }
    if (o.dateStyle) { o.year = 'numeric'; o.month = o.dateStyle === 'short' ? 'numeric' : o.dateStyle === 'medium' ? 'short' : 'long'; o.day = 'numeric'; if (o.dateStyle === 'full') o.weekday = 'long'; }
    if (o.timeStyle) { o.hour = 'numeric'; o.minute = '2-digit'; if (o.timeStyle !== 'short') o.second = '2-digit'; }
    var h12 = o.hourCycle ? (o.hourCycle === 'h11' || o.hourCycle === 'h12') : o.hour12 !== false;
    this._o = o; this._h12 = h12; this._tz = tz;
  }
  var dp = {};
  dp.formatToParts = function (d) {
    var t = d === undefined ? new Date() : new Date(+d), o = this._o, p = [];
    function lit(s) { p.push({ type: 'literal', value: s }); }
    var date = [];
    if (o.weekday) date.push(['weekday', o.weekday === 'long' ? DAY[t.getUTCDay()] : DAY[t.getUTCDay()].slice(0, 3)]);
    var m = t.getUTCMonth(), textMonth = o.month && o.month !== 'numeric' && o.month !== '2-digit';
    if (o.weekday && (o.month || o.day)) { p.push({ type: 'weekday', value: date[0][1] }); lit(', '); date = []; }
    else if (o.weekday) p.push({ type: 'weekday', value: date[0][1] });
    if (textMonth) {
      p.push({ type: 'month', value: o.month === 'long' ? MON[m] : MON[m].slice(0, 3) });
      if (o.day) { lit(' '); p.push({ type: 'day', value: o.day === '2-digit' ? pad(t.getUTCDate(), 2) : String(t.getUTCDate()) }); }
      if (o.year) { lit(o.day ? ', ' : ' '); p.push({ type: 'year', value: String(t.getUTCFullYear()) }); }
    } else if (o.month || o.day || o.year) {
      var parts = [];
      if (o.month) parts.push({ type: 'month', value: o.month === '2-digit' ? pad(m + 1, 2) : String(m + 1) });
      if (o.day) parts.push({ type: 'day', value: o.day === '2-digit' ? pad(t.getUTCDate(), 2) : String(t.getUTCDate()) });
      if (o.year) parts.push({ type: 'year', value: o.year === '2-digit' ? pad(t.getUTCFullYear() % 100, 2) : String(t.getUTCFullYear()) });
      parts.forEach(function (x, i) { if (i) lit('/'); p.push(x); });
    }
    if (o.hour || o.minute || o.second) {
      if (p.length) lit(', ');
      var h = t.getUTCHours();
      if (o.hour) {
        var hv = this._h12 ? (o.hourCycle === 'h11' ? h % 12 : (h % 12 || 12)) : h;
        p.push({ type: 'hour', value: o.hour === '2-digit' || (!this._h12 && o.minute) ? pad(hv, 2) : String(hv) });
      }
      if (o.minute) { if (o.hour) lit(':'); p.push({ type: 'minute', value: pad(t.getUTCMinutes(), 2) }); }
      if (o.second) { lit(':'); p.push({ type: 'second', value: pad(t.getUTCSeconds(), 2) }); }
      if (o.hour && this._h12) { lit(' '); p.push({ type: 'dayPeriod', value: h < 12 ? 'AM' : 'PM' }); }
    }
    return p;
  };
  dp.format = function (d) { return this.formatToParts(d).map(function (x) { return x.value; }).join(''); };
  dp.formatRange = function (a, b) { return this.format(a) + ' – ' + this.format(b); };
  dp.formatRangeToParts = function (a, b) { return this.formatToParts(a).concat([{ type: 'literal', value: ' – ' }], this.formatToParts(b)); };
  dp.resolvedOptions = function () {
    var r = { locale: 'en-US', calendar: 'gregory', numberingSystem: 'latn', timeZone: this._tz };
    for (var k in this._o) if (k !== 'timeZone') r[k] = this._o[k];
    if (this._o.hour) { r.hourCycle = this._o.hourCycle || (this._h12 ? 'h12' : 'h23'); r.hour12 = this._h12; }
    return r;
  };
  cls('DateTimeFormat', DTF, dp);
  if (only) return;

  // ---- NumberFormat
  var CUR = { USD: '$', EUR: '€', GBP: '£', JPY: '¥' };
  function group(s) { return s.replace(/\B(?=(\d{3})+(?!\d))/g, ','); }
  function NF(loc, o) {
    if (!(this instanceof NF)) return new NF(loc, o);
    o = Object.assign({}, o || {});
    this._o = o;
    var st = o.style || 'decimal';
    this._min = o.minimumFractionDigits != null ? o.minimumFractionDigits : (st === 'currency' ? 2 : 0);
    this._max = o.maximumFractionDigits != null ? Math.max(o.maximumFractionDigits, this._min) : Math.max(this._min, st === 'currency' ? 2 : st === 'percent' ? 0 : 3);
  }
  var np = {};
  np.formatToParts = function (v) {
    var o = this._o, st = o.style || 'decimal', p = [], n = Number(v);
    if (st === 'percent') n *= 100;
    var neg = n < 0 || Object.is(n, -0); n = Math.abs(n);
    if (neg && n !== 0) p.push({ type: 'minusSign', value: '-' });
    if (st === 'currency') p.push({ type: 'currency', value: CUR[o.currency] || (o.currency + ' ') });
    var suffix = '', exp = null;
    if (o.notation === 'compact' && n >= 1000) {
      var u = [[1e12, 'T'], [1e9, 'B'], [1e6, 'M'], [1e3, 'K']];
      for (var i = 0; i < u.length; i++) if (n >= u[i][0]) { n /= u[i][0]; suffix = u[i][1]; break; }
    } else if (o.notation === 'scientific' || o.notation === 'engineering') {
      exp = n === 0 ? 0 : Math.floor(Math.log10(n)); n /= Math.pow(10, exp);
    }
    var s;
    if (o.maximumSignificantDigits != null && o.roundingPriority !== 'morePrecision') {
      s = String(Number(n.toPrecision(o.maximumSignificantDigits)));
    } else {
      var min = this._min, max = o.notation === 'compact' && o.maximumFractionDigits == null ? (n < 100 ? 1 : 0) : this._max;
      if (exp !== null && o.maximumFractionDigits == null) max = 3;
      s = n.toFixed(Math.min(max, 20));
      if (s.indexOf('.') >= 0) { s = s.replace(/0+$/, ''); var f = s.split('.')[1]; while (f.length < min) { s += '0'; f += '0'; } s = s.replace(/\.$/, ''); }
    }
    var ip = s.split('.');
    p.push({ type: 'integer', value: o.useGrouping === false ? ip[0] : group(ip[0]) });
    if (ip[1]) { p.push({ type: 'decimal', value: '.' }, { type: 'fraction', value: ip[1] }); }
    if (exp !== null) p.push({ type: 'exponentSeparator', value: 'E' }, { type: 'exponentInteger', value: String(exp) });
    if (suffix) p.push({ type: 'compact', value: suffix });
    if (st === 'percent') p.push({ type: 'percentSign', value: '%' });
    if (st === 'unit') {
      var un = o.unit || '', long = o.unitDisplay === 'long';
      p.push({ type: 'literal', value: ' ' }, { type: 'unit', value: long ? un + (Number(v) === 1 ? '' : 's') : un });
    }
    return p;
  };
  np.format = function (v) { return this.formatToParts(v).map(function (x) { return x.value; }).join(''); };
  np.formatRange = function (a, b) { return this.format(a) + '–' + this.format(b); };
  np.formatRangeToParts = function (a, b) { return this.formatToParts(a).concat([{ type: 'literal', value: '–' }], this.formatToParts(b)); };
  np.resolvedOptions = function () { return Object.assign({ locale: 'en-US', numberingSystem: 'latn', style: 'decimal', minimumFractionDigits: this._min, maximumFractionDigits: this._max }, this._o); };
  cls('NumberFormat', NF, np);

  // ---- PluralRules
  function PR(loc, o) { if (!(this instanceof PR)) return new PR(loc, o); this._o = o || {}; }
  cls('PluralRules', PR, {
    select: function (n) {
      var o = this._o;
      if (o.type === 'ordinal') { var t = n % 10, h = n % 100; return t === 1 && h !== 11 ? 'one' : t === 2 && h !== 12 ? 'two' : t === 3 && h !== 13 ? 'few' : 'other'; }
      return n === 1 && !(o.minimumFractionDigits > 0) ? 'one' : 'other';
    },
    resolvedOptions: function () { return { locale: 'en-US', type: this._o.type || 'cardinal', pluralCategories: ['one', 'other'] }; },
  });

  // ---- RelativeTimeFormat
  function RTF(loc, o) { if (!(this instanceof RTF)) return new RTF(loc, o); this._o = o || {}; }
  cls('RelativeTimeFormat', RTF, {
    format: function (v, unit) {
      unit = String(unit).replace(/s$/, ''); v = Number(v);
      if (this._o.numeric === 'auto') {
        if (v === 0 && unit === 'day') return 'today';
        if (v === 1 && unit === 'day') return 'tomorrow';
        if (v === -1 && unit === 'day') return 'yesterday';
        if (v === 0 && unit === 'second') return 'now';
        if (v === 0) return 'this ' + unit;
      }
      var a = Math.abs(v), u = unit + (a === 1 ? '' : 's');
      return v < 0 || Object.is(v, -0) ? a + ' ' + u + ' ago' : 'in ' + a + ' ' + u;
    },
    formatToParts: function (v, u) { return [{ type: 'literal', value: this.format(v, u) }]; },
    resolvedOptions: function () { return { locale: 'en-US', style: 'long', numeric: this._o.numeric || 'always', numberingSystem: 'latn' }; },
  });

  // ---- ListFormat, DisplayNames, DurationFormat
  function LF(loc, o) { if (!(this instanceof LF)) return new LF(loc, o); this._o = o || {}; }
  cls('ListFormat', LF, {
    format: function (l) {
      l = Array.from(l); var w = this._o.type === 'disjunction' ? ' or ' : ' and ';
      return l.length < 3 ? l.join(w) : l.slice(0, -1).join(', ') + ',' + w + l[l.length - 1];
    },
    formatToParts: function (l) { return [{ type: 'literal', value: this.format(l) }]; },
  });
  var NAMES = { region: { CA: 'Canada', US: 'United States', GB: 'United Kingdom', DE: 'Germany' }, script: { arab: 'Arabic', latn: 'Latin' }, language: { en: 'English', de: 'German', fr: 'French' }, currency: { USD: 'US Dollar', EUR: 'Euro' } };
  function DN(loc, o) { if (!(this instanceof DN)) return new DN(loc, o); this._o = o || {}; }
  cls('DisplayNames', DN, {
    of: function (c) { var t = NAMES[this._o.type] || {}; return t[c] || t[String(c).toLowerCase()] || c; },
    resolvedOptions: function () { return { locale: 'en-US', type: this._o.type, style: 'long', fallback: 'code' }; },
  });
  function DF(loc, o) { if (!(this instanceof DF)) return new DF(loc, o); this._o = o || {}; }
  cls('DurationFormat', DF, {
    format: function (d) {
      var out = [];
      ['years', 'months', 'weeks', 'days', 'hours', 'minutes', 'seconds', 'milliseconds'].forEach(function (k) { if (d[k]) out.push(d[k] + ' ' + (d[k] === 1 ? k.slice(0, -1) : k)); });
      return out.join(', ') || '0 seconds';
    },
    formatToParts: function (d) { return [{ type: 'literal', value: this.format(d) }]; },
  });

  // ---- Locale, getCanonicalLocales
  I.getCanonicalLocales = function (l) { return sup(l); };
  function Loc(tag) {
    if (!(this instanceof Loc)) throw new TypeError('Locale needs new');
    this._t = String(tag);
    var s = this._t.split('-');
    this.language = s[0];
    this.region = s.filter(function (x) { return /^[A-Z]{2}$/.test(x); })[0];
    this.baseName = this._t;
  }
  Loc.prototype = {
    constructor: Loc,
    toString: function () { return this._t; },
    maximize: function () { return this; },
    minimize: function () { return this; },
    getWeekInfo: function () { return { firstDay: 7, weekend: [6, 7], minimalDays: 1 }; },
    getCalendars: function () { return ['gregory']; },
    getCollations: function () { return ['emoji', 'eor']; },
    getHourCycles: function () { return ['h12']; },
    getNumberingSystems: function () { return ['latn']; },
    getTimeZones: function () { return ['UTC']; },
    getTextInfo: function () { return { direction: 'ltr' }; },
  };
  Object.defineProperty(Loc.prototype, 'variants', { get: function () { return undefined; } });
  Object.defineProperty(Loc.prototype, 'weekInfo', { get: function () { return this.getWeekInfo(); } });
  Object.defineProperty(Loc.prototype, 'textInfo', { get: function () { return this.getTextInfo(); } });
  I.Locale = Loc;

  // The feature tests, checked here so a broken shim shows in the log at once.
  var bad = [];
  try { if (new NF('en', { style: 'unit', unit: 'bit', unitDisplay: 'long', notation: 'scientific' }).format(1e4) !== '1E4 bits') bad.push('nf-sci'); } catch (e) { bad.push('nf-sci!'); }
  try {
    var c = new NF('en', { notation: 'compact', minimumSignificantDigits: 3, maximumSignificantDigits: 3, minimumFractionDigits: 2, maximumFractionDigits: 2, roundingPriority: 'morePrecision' }).format(1e8);
    if (c !== '100.00M') bad.push('nf-compact ' + c);
  } catch (e) { bad.push('nf-compact!'); }
  try { if (new DTF('en', { hourCycle: 'h11', hour: 'numeric' }).formatToParts(0)[2].type !== 'dayPeriod') bad.push('dtf-h11'); } catch (e) { bad.push('dtf-h11!'); }
  try { new DTF('en', { dateStyle: 'short', hour: 'numeric' }).format(new Date(0)); bad.push('dtf-style'); } catch (e) {}
  if (new PR('en', { minimumFractionDigits: 2 }).select(1) === 'one') bad.push('pr');
  console.log('intl-shim: installed' + (bad.length ? ', failing ' + bad.join(' ') : ', all feature tests pass'));
})();
