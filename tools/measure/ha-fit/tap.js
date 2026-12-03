// ha-fit's tap (test harness, not page content): HA's `action` event on the first tile card's
// action target, as its action handler fires it after a tap. It opens the more-info dialog.
(function () {
  var card = document.querySelector('hui-tile-card');
  if (!card) { console.log('ha-tap none'); return; }
  var target = card, all = card.querySelectorAll('*');
  for (var i = 0; i < all.length; i++) { if (all[i].actionHandler) { target = all[i]; break; } }
  var e = new Event('action', { bubbles: true, composed: true });
  e.detail = { action: 'tap' };
  target.dispatchEvent(e);
  console.log('ha-tap ' + target.localName);
})();
