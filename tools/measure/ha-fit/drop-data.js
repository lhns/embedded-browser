// ha-fit's plain-data census (test harness only, docs/js/ha-fit.md): drops, in place, the app
// data a page could fetch again (its state model and registries, services, translations,
// the socket library's copies), so the heap report after it shows what that data takes. Run last:
// the page does not work after it.
(function () {
  var ha = document.querySelector('home-assistant');
  var h = ha && ha.hass;
  var keys = ['states', 'entities', 'devices', 'areas', 'floors', 'services', 'resources',
    'translationMetadata', 'panels', 'themes', 'userData', 'systemData', 'config'];
  var n = 0, json = 0;
  function empty(v) {
    if (!v || typeof v !== 'object') return;
    try { json += JSON.stringify(v).length; } catch (e) { /* cycles: not counted */ }
    if (Array.isArray(v)) { v.length = 0; } else { Object.keys(v).forEach(function (p) { delete v[p]; }); }
    n++;
  }
  // The socket library's collections keep their own copy of each subscribed state.
  var conn = h && h.connection;
  if (conn) {
    Object.keys(conn).forEach(function (k) {
      var c = conn[k];
      if (k[0] === '_' && c && typeof c === 'object' && 'state' in c) empty(c.state);
    });
  }
  if (h) {
    keys.forEach(function (k) {
      empty(h[k]);
    });
  }
  console.log('ha-drop ' + n + ' json=' + json);
})();
