// ha-fit's tap (test harness, not page content): HA's `action` event on the first tile card's
// action target, as its action handler fires it after a tap. It opens the more-info dialog.
// The search enters open shadow roots (see state.js), so it finds the card with real Shadow DOM.
(function () {
  function deep(scope, out) {
    var l = scope.querySelectorAll('*');
    for (var i = 0; i < l.length; i++) {
      out.push(l[i]);
      var r = l[i].shadowRoot;
      if (r && !l[i].contains(r)) deep(r, out);
    }
    return out;
  }
  var card = null, all = deep(document, []);
  for (var i = 0; i < all.length && !card; i++) if (all[i].localName === 'hui-tile-card') card = all[i];
  if (!card) { console.log('ha-tap none'); return; }
  var target = card, inner = deep(card, []);
  var sr = card.shadowRoot;
  if (sr && !card.contains(sr)) inner = deep(sr, inner);
  for (var j = 0; j < inner.length; j++) { if (inner[j].actionHandler) { target = inner[j]; break; } }
  var e = new Event('action', { bubbles: true, composed: true });
  e.detail = { action: 'tap' };
  target.dispatchEvent(e);
  console.log('ha-tap ' + target.localName + ' entity=' + (card._config && card._config.entity));
})();
