// ha-fit's stand-in for an `indexedDB` kept in the browser's store (test harness only,
// docs/js/ha-fit.md): the smallest API a key-value cache uses (`open`, one object store,
// `get`/`put`/`delete`/`clear`, transactions that complete). A value put is taken off the JS
// heap, as a store on SD would take it: its JSON size is counted (`__haFitIdbBytes`) and the
// value dropped, so a later `get` misses and the page loads it again. What the page then
// stops holding is the measurement. Not for the browser.
(function () {
  if (typeof indexedDB !== 'undefined') return;
  globalThis.__haFitIdbBytes = 0;
  function later(f) { setTimeout(f, 0); }
  function Request() { this.result = undefined; this.error = null; this.readyState = 'pending'; }
  function done(req, result, tx) {
    later(function () {
      req.result = result;
      req.readyState = 'done';
      if (req.onsuccess) req.onsuccess({ target: req });
      if (tx) { tx._n--; tx._settle(); }
    });
    return req;
  }
  function Store(tx) { this.transaction = tx; }
  Store.prototype.get = function () { this.transaction._n++; return done(new Request(), undefined, this.transaction); };
  Store.prototype.getAll = function () { this.transaction._n++; return done(new Request(), [], this.transaction); };
  Store.prototype.getAllKeys = Store.prototype.getAll;
  Store.prototype.put = function (value, key) {
    try { globalThis.__haFitIdbBytes += JSON.stringify(value).length; } catch (e) { /* not JSON */ }
    this.transaction._n++;
    return done(new Request(), key, this.transaction);
  };
  Store.prototype.add = Store.prototype.put;
  Store.prototype.delete = function () { this.transaction._n++; return done(new Request(), undefined, this.transaction); };
  Store.prototype.clear = Store.prototype.delete;
  function Transaction(db) { this.db = db; this._n = 0; this.error = null; this._done = false; var t = this; later(function () { t._settle(); }); }
  Transaction.prototype.objectStore = function () { return new Store(this); };
  // Completes once no request is pending (checked after each request and once at the start).
  Transaction.prototype._settle = function () {
    if (this._done || this._n > 0) return;
    this._done = true;
    var t = this;
    later(function () { if (t.oncomplete) t.oncomplete({ target: t }); });
  };
  Transaction.prototype.abort = function () {};
  function Database(name) { this.name = name; this.objectStoreNames = { contains: function () { return true; } }; }
  Database.prototype.createObjectStore = function () { return new Store(new Transaction(this)); };
  Database.prototype.transaction = function () { return new Transaction(this); };
  Database.prototype.close = function () {};
  globalThis.indexedDB = {
    open: function (name) {
      var req = new Request();
      later(function () {
        req.result = new Database(name);
        req.readyState = 'done';
        if (req.onupgradeneeded) req.onupgradeneeded({ target: req });
        if (req.onsuccess) req.onsuccess({ target: req });
      });
      return req;
    },
    deleteDatabase: function () { return done(new Request(), undefined); },
  };
})();
