// Census probe (measurement only, not page content): one `PROBE {...}` log line.
// ready: document.readyState; els: element count; marks: how many elements carry each
// framework key (React `__reactFiber$`/`__reactProps$`/`__reactContainer$`, Vue `__vue`,
// Svelte `__svelte`, Alpine `_x_`, Lit `__lit`); globals: framework globals present;
// text: characters of body text (a blank page has ~0); shadow: elements with a shadow root.
(function () {
  var marks = {}, shadow = 0, all = document.getElementsByTagName('*');
  var keys = [['__reactFiber$', '__reactFiber'], ['__reactProps$', '__reactProps'],
    ['__reactContainer$', '__reactContainer'], ['__vue', '__vue'], ['__svelte', '__svelte'],
    ['_x_', '_x_'], ['__lit', '__lit']];
  for (var i = 0; i < all.length; i++) {
    var el = all[i];
    if (el.shadowRoot) shadow++;
    var seen = {};
    var ks = Object.keys(el);
    for (var q = 0; q < ks.length; q++) {
      var k = ks[q];
      for (var j = 0; j < keys.length; j++) {
        if (!seen[keys[j][1]] && k.indexOf(keys[j][0]) === 0) {
          seen[keys[j][1]] = 1;
          marks[keys[j][1]] = (marks[keys[j][1]] || 0) + 1;
        }
      }
    }
  }
  var globals = [];
  ['__NEXT_DATA__', 'next', '__NUXT__', 'React', 'Vue', 'Alpine', 'htmx', 'jQuery', 'ng',
    'angular'].forEach(function (g) { if (Object.prototype.hasOwnProperty.call(window, g)) globals.push(g); });
  var text = 0;
  try { text = (document.body.textContent || '').trim().length; } catch (e) {}
  console.log('PROBE ' + JSON.stringify({ ready: document.readyState, els: all.length, marks: marks,
    globals: globals, text: text, shadow: shadow }));
})();
