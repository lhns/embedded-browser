// ha-fit's probe (test harness, not page content): what the page shows, as one log line.
(function () {
  function t(f) { try { return f(); } catch (e) { return 'err:' + e; } }
  var all = document.querySelectorAll('*');
  var tags = {};
  for (var i = 0; i < all.length; i++) {
    var n = all[i].localName;
    if (/^hui-.*-card$/.test(n) || n === 'hui-card') tags[n] = (tags[n] || 0) + 1;
  }
  var h = t(function () { return document.querySelector('home-assistant').hass; });
  var st = t(function () { return Object.keys(h.states).length; });
  var bed = t(function () { return h.states['light.bed_light'].state; });
  var dialog = t(function () { return document.querySelectorAll('ha-more-info-dialog').length; });
  console.log('ha-state elements=' + all.length + ' states=' + st + ' bed=' + bed + ' dialog=' + dialog +
    ' cards=' + JSON.stringify(tags));
})();
