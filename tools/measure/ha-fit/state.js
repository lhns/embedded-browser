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
  // The layout signature: the distinct rounded left edges and widths of the cards that have a
  // box, as `x:width`. The sections view's two columns show two edges; a grid squeezed into one
  // narrow column shows one, and narrower cards change the widths.
  var tags = {}, dialog = 0, styles = 0, lefts = {};
  for (var i = 0; i < all.length; i++) {
    var n = all[i].localName;
    if (/^hui-.*-card$/.test(n) || n === 'hui-card') {
      tags[n] = (tags[n] || 0) + 1;
      var r = t(function () { return all[i].getBoundingClientRect(); });
      if (r && r.width > 0) lefts[Math.round(r.left) + ':' + Math.round(r.width)] = 1;
    }
    if (n === 'ha-more-info-dialog') dialog++;
    if (n === 'style') styles++;
  }
  var h = t(function () { return document.querySelector('home-assistant').hass; });
  var st = t(function () { return Object.keys(h.states).length; });
  var bed = t(function () { return h.states['light.bed_light'].state; });
  console.log('ha-state elements=' + all.length + ' states=' + st + ' bed=' + bed + ' dialog=' + dialog +
    ' roots=' + roots + ' containers=' + containers + ' styles=' + styles +
    ' layout=' + Object.keys(lefts).sort(function (x, y) { return parseInt(x) - parseInt(y) || parseInt(x.split(':')[1]) - parseInt(y.split(':')[1]); }).join(',') +
    ' cards=' + JSON.stringify(tags));
})();
