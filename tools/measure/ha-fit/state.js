// ha-fit's probe (test harness, not page content): what the page shows, as one log line.
// Counts are shadow-including: with real Shadow DOM a root's tree is not among its host's
// descendants, so the walk enters every open root (`roots`); the shim's container root is a
// light child of its host (`host.contains(root)`), already in the walk (`containers`).
(function () {
  function t(f) { try { return f(); } catch (e) { return 'err:' + e; } }
  var roots = 0, containers = 0;
  function deep(scope, out) {
    var l = scope.querySelectorAll('*');
    for (var i = 0; i < l.length; i++) {
      out.push(l[i]);
      var r = l[i].shadowRoot;
      if (r && !l[i].contains(r)) { roots++; deep(r, out); } else if (r) containers++;
    }
    return out;
  }
  var all = deep(document, []);
  var tags = {}, dialog = 0, styles = 0;
  for (var i = 0; i < all.length; i++) {
    var n = all[i].localName;
    if (/^hui-.*-card$/.test(n) || n === 'hui-card') tags[n] = (tags[n] || 0) + 1;
    if (n === 'ha-more-info-dialog') dialog++;
    if (n === 'style') styles++;
  }
  var h = t(function () { return document.querySelector('home-assistant').hass; });
  var st = t(function () { return Object.keys(h.states).length; });
  var bed = t(function () { return h.states['light.bed_light'].state; });
  console.log('ha-state elements=' + all.length + ' states=' + st + ' bed=' + bed + ' dialog=' + dialog +
    ' roots=' + roots + ' containers=' + containers + ' styles=' + styles +
    ' cards=' + JSON.stringify(tags));
})();
