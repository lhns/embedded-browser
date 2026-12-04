// Measurement probe: plain-data subtrees reachable from the page's JS roots, with a single entry
// edge (every inner object reached once), sized by a 32-bit QuickJS model. Then wraps the largest
// in Proxies that note the first read, for datatouch.js after the push and the tap.
(function () {
  var OP = Object.prototype, AP = Array.prototype;
  var inb = new Map(), order = [], paths = new Map();
  function isObj(v) { return v !== null && (typeof v === 'object' || typeof v === 'function'); }
  function plainProto(o) { var p = Object.getPrototypeOf(o); return p === OP || p === null || p === AP; }
  function strSize(s) { return 24 + s.length; }
  var roots = [['globalThis', globalThis]];
  var ha = document.querySelector('home-assistant');
  if (ha) roots.push(['ha', ha]);
  document.querySelectorAll('*').forEach(function (e, i) { var n = e.localName || e.tagName || ''; if (String(n).indexOf('-') > 0) roots.push([n + '#' + i, e]); });
  ['DateTimeFormat', 'NumberFormat', 'PluralRules', 'RelativeTimeFormat', 'DisplayNames', 'ListFormat', 'Locale'].forEach(function (k) { if (Intl[k]) roots.push(['Intl.' + k, Intl[k]]); });
  var stack = [];
  roots.forEach(function (r) { stack.push([r[1], r[0]]); });
  var n = 0;
  while (stack.length && n < 3e6) {
    var it = stack.pop(), o = it[0];
    if (!isObj(o)) continue;
    var c = inb.get(o);
    if (c !== undefined) { inb.set(o, c + 1); continue; }
    inb.set(o, 1); paths.set(o, it[1]); order.push(o); n++;
    var keys;
    try { keys = Object.getOwnPropertyNames(o); } catch (e) { continue; }
    if (keys.length > 200000) continue;
    for (var i = 0; i < keys.length; i++) {
      var d;
      try { d = Object.getOwnPropertyDescriptor(o, keys[i]); } catch (e) { continue; }
      if (!d || !('value' in d)) continue;
      if (isObj(d.value)) stack.push([d.value, it[1].length < 120 ? it[1] + '.' + keys[i] : it[1]]);
    }
  }
  // plain + size, children before parents (reverse discovery order is not topological; memoize)
  var info = new Map();
  function measure(o) {
    var m = info.get(o);
    if (m) return m;
    m = { plain: false, size: 0, single: true };
    info.set(o, m);
    if (typeof o === 'function' || !plainProto(o)) return m;
    var keys = Object.getOwnPropertyNames(o), size = 64 + 8 * keys.length, plain = true, single = true;
    for (var i = 0; i < keys.length; i++) {
      var d = Object.getOwnPropertyDescriptor(o, keys[i]);
      if (!('value' in d)) { plain = false; break; }
      var v = d.value;
      if (typeof v === 'string') size += strSize(v);
      else if (isObj(v)) {
        var cm = measure(v);
        if (!cm.plain) { plain = false; break; }
        if (inb.get(v) !== 1) single = false;
        size += cm.size; single = single && cm.single;
      }
    }
    m.plain = plain; m.size = plain ? size : 0; m.single = single;
    return m;
  }
  var tops = [];
  order.forEach(function (o) { measure(o); });
  order.forEach(function (o) {
    var m = info.get(o);
    if (!m.plain || !m.single || m.size < 2048) return;
    tops.push([m.size, paths.get(o), o, inb.get(o)]);
  });
  // keep maximal subtrees: drop those inside another reported one (path prefix)
  tops.sort(function (a, b) { return b[0] - a[0]; });
  var kept = [], total = 0;
  tops.forEach(function (t) {
    if (kept.some(function (k) { return t[1].indexOf(k[1] + '.') === 0; })) return;
    kept.push(t); total += t[0];
  });
  var allPlain = 0;
  order.forEach(function (o) { var m = info.get(o); if (m.plain) allPlain += 64; });
  console.log('datacensus objects ' + order.length + ', single-entry plain subtrees >= 2 KB: ' + kept.length + ', ' + (total / 1048576).toFixed(2) + ' MB (model)');
  kept.slice(0, 30).forEach(function (t) { console.log('datacensus ' + (t[0] / 1024).toFixed(0) + ' KB in=' + t[3] + ' ' + t[1]); });
  // touch tracking on the 40 largest: replace the parent's slot by a Proxy
  var touched = globalThis.__dcTouched = {};
  var wrapped = 0, wrappedBytes = 0;
  kept.slice(0, 40).forEach(function (t) {
    var path = t[1], dot = path.lastIndexOf('.');
    if (dot < 0) return;
    var key = path.slice(dot + 1), target = t[2];
    // find the parent among discovered objects with that path
    var parentPath = path.slice(0, dot), parent = null;
    for (var i = 0; i < order.length && !parent; i++) if (paths.get(order[i]) === parentPath && order[i][key] === target) parent = order[i];
    if (!parent) return;
    var d = Object.getOwnPropertyDescriptor(parent, key);
    if (!d || !d.writable) return;
    var name = path;
    try {
      parent[key] = new Proxy(target, { get: function (o, k, r) { touched[name] = (touched[name] || 0) + 1; return Reflect.get(o, k, r); }, has: function (o, k) { touched[name] = (touched[name] || 0) + 1; return Reflect.has(o, k); }, ownKeys: function (o) { touched[name] = (touched[name] || 0) + 1; return Reflect.ownKeys(o); } });
      wrapped++; wrappedBytes += t[0];
    } catch (e) {}
  });
  globalThis.__dcKept = kept.slice(0, 40).map(function (t) { return [t[0], t[1]]; });
  console.log('datacensus wrapped ' + wrapped + ' (' + (wrappedBytes / 1048576).toFixed(2) + ' MB)');
})();
