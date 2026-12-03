// HA real-frontend measurement over CDP (docs/js/home-assistant-real.md).
// node measure.mjs <cdp-port> <url> <outdir> <tokens.json> <wait-ms>
// Writes: cov-render.json, cov-toggle.json (precise function coverage, with sources' urls),
// dom.json (deep node counts), heap.heapsnapshot, shot-*.png, requests.txt, toggle.json.
import { writeFileSync, readFileSync, createWriteStream } from 'node:fs';
const [port, url, out, tokFile, wait, ...steps] = process.argv.slice(2);
const tok = JSON.parse(readFileSync(tokFile, 'utf8'));
const origin = new URL(url).origin;
const hassTokens = { hassUrl: origin, clientId: origin + '/', expires: Date.now() + 1800e3, expires_in: 1800, refresh_token: tok.refresh_token, access_token: tok.access_token };
const tab = await (await fetch(`http://127.0.0.1:${port}/json/new?about:blank`, { method: 'PUT' })).json();
const ws = new WebSocket(tab.webSocketDebuggerUrl);
let id = 0; const pend = new Map(); const urls = []; const handlers = {}; const frames = []; const resp = []; const fin = new Map();
const send = (method, params = {}) => new Promise((res, rej) => { const i = ++id; pend.set(i, { res, rej, method }); ws.send(JSON.stringify({ id: i, method, params })); });
ws.onmessage = (ev) => {
  const m = JSON.parse(ev.data);
  if (m.id && pend.has(m.id)) { const p = pend.get(m.id); pend.delete(m.id); m.error ? p.rej(new Error(p.method + ': ' + JSON.stringify(m.error))) : p.res(m.result); }
  else if (m.method === 'Network.requestWillBeSent') urls.push(m.params.request.url);
  else if (m.method === 'Network.webSocketFrameSent') frames.push({ dir: 'sent', t: m.params.timestamp, data: m.params.response.payloadData });
  else if (m.method === 'Network.webSocketFrameReceived') frames.push({ dir: 'recv', t: m.params.timestamp, data: m.params.response.payloadData });
  else if (m.method === 'Network.responseReceived') resp.push({ url: m.params.response.url, len: m.params.response.encodedDataLength, type: m.params.type, mime: m.params.response.mimeType, id: m.params.requestId });
  else if (m.method === 'Network.loadingFinished') fin.set(m.params.requestId, m.params.encodedDataLength);
  else if (handlers[m.method]) handlers[m.method](m.params);
};
await new Promise((r) => (ws.onopen = r));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const evaluate = async (expr) => { const r = await send('Runtime.evaluate', { expression: expr, returnByValue: true, awaitPromise: true }); if (r.exceptionDetails) throw new Error(JSON.stringify(r.exceptionDetails)); return r.result.value; };
await send('Network.enable'); await send('Page.enable'); await send('Runtime.enable');
await send('Network.setBypassServiceWorker', { bypass: true });
await send('Emulation.setDeviceMetricsOverride', { width: 1024, height: 600, deviceScaleFactor: 1, mobile: false });
await send('Page.addScriptToEvaluateOnNewDocument', { source: `if (!localStorage.getItem('hassTokens')) localStorage.setItem('hassTokens', ${JSON.stringify(JSON.stringify(hassTokens))});` });
await send('Debugger.enable');
const scripts = new Map();
handlers['Debugger.scriptParsed'] = (p) => scripts.set(p.scriptId, p.url);
await send('Profiler.enable');
await send('Profiler.startPreciseCoverage', { callCount: true, detailed: false });
await send('Page.navigate', { url });
await sleep(Number(wait));
const takeCov = async (name) => {
  const { result } = await send('Profiler.takePreciseCoverage');
  // Sources, so offsets can be resolved against exactly what V8 compiled.
  for (const s of result) if (!s.source) { try { s.source = (await send('Debugger.getScriptSource', { scriptId: s.scriptId })).scriptSource; } catch { s.source = null; } }
  writeFileSync(`${out}/cov-${name}.json`, JSON.stringify(result));
  return result;
};
await takeCov('render');
const shot = async (n) => writeFileSync(`${out}/shot-${n}.png`, Buffer.from((await send('Page.captureScreenshot', { format: 'png' })).data, 'base64'));
await shot('render');
writeFileSync(`${out}/requests.txt`, urls.join('\n'));
writeFileSync(`${out}/location.txt`, await evaluate('location.href'));

// Deep DOM census, shadow trees included.
const census = `(() => {
  const r = { elements: 0, text: 0, wsText: 0, textBytes: 0, comments: 0, shadowRoots: 0, displayNone: 0, inline: 0, box: 0, hiddenByAncestor: 0,
    pseudo: 0, styleEls: 0, styleRules: 0, adopted: new Set(), docRules: 0, tags: {}, svgEls: 0, customEls: 0, slots: 0, maxDepth: 0 };
  const enc = new TextEncoder();
  const walk = (n, hidden, depth) => {
    if (depth > r.maxDepth) r.maxDepth = depth;
    for (let c = n.firstChild; c; c = c.nextSibling) {
      if (c.nodeType === 1) {
        r.elements++;
        const t = c.localName; r.tags[t] = (r.tags[t] || 0) + 1;
        if (t.includes('-')) r.customEls++;
        if (c.namespaceURI === 'http://www.w3.org/2000/svg') r.svgEls++;
        if (t === 'slot') r.slots++;
        if (t === 'style') { r.styleEls++; try { r.styleRules += c.sheet ? c.sheet.cssRules.length : 0; } catch {} }
        let h = hidden;
        if (!h) {
          const cs = getComputedStyle(c);
          if (cs.display === 'none') { r.displayNone++; h = true; }
          else if (cs.display === 'contents') r.inline++;
          else if (cs.display === 'inline') r.inline++; else r.box++;
          for (const ps of ['::before', '::after']) { const p = getComputedStyle(c, ps).content; if (p && p !== 'none' && p !== 'normal') r.pseudo++; }
        } else r.hiddenByAncestor++;
        if (c.shadowRoot) { r.shadowRoots++; for (const s of c.shadowRoot.adoptedStyleSheets) r.adopted.add(s); walk(c.shadowRoot, h, depth + 1); }
        walk(c, h, depth + 1);
      } else if (c.nodeType === 3) {
        r.text++; const s = c.data; if (!s.trim()) r.wsText++; else if (!hidden) r.textBytes += enc.encode(s).length;
      } else if (c.nodeType === 8) r.comments++;
    }
  };
  walk(document, false, 0);
  for (const s of document.adoptedStyleSheets) r.adopted.add(s);
  for (const s of document.styleSheets) { try { r.docRules += s.cssRules.length; } catch {} }
  let adoptedRules = 0; for (const s of r.adopted) adoptedRules += s.cssRules.length;
  const nAdopted = r.adopted.size; delete r.adopted;
  r.adoptedSheets = nAdopted; r.adoptedRules = adoptedRules;
  r.tags = Object.entries(r.tags).sort((a, b) => b[1] - a[1]).slice(0, 60);
  return r;
})()`;
writeFileSync(`${out}/dom-render.json`, JSON.stringify(await evaluate(census), null, 1));

// V8 heap after render, after a GC.
await send('HeapProfiler.enable');
await send('HeapProfiler.collectGarbage');
const usage = await send('Runtime.getHeapUsage');
writeFileSync(`${out}/heap-usage.json`, JSON.stringify(usage));
const hs = createWriteStream(`${out}/render.heapsnapshot`);
handlers['HeapProfiler.addHeapSnapshotChunk'] = (p) => hs.write(p.chunk);
await send('HeapProfiler.takeHeapSnapshot', { reportProgress: false, captureNumericValue: false });
await new Promise((r) => hs.end(r));

// Optional steps before the toggle: click:<visible text> clicks the deepest element holding that text.
for (const st of steps) {
  if (!st.startsWith('click:')) continue;
  const text = st.slice(6);
  const at = await evaluate(`(() => { let best = null; const walk = (n) => { for (const c of n.querySelectorAll('*')) { if (c.shadowRoot) walk(c.shadowRoot); if (!best && c.children.length === 0 && c.textContent.trim() === ${JSON.stringify(text)} && c.getBoundingClientRect().width > 0) best = c; } }; walk(document); if (!best) return null; const b = best.getBoundingClientRect(); return { x: b.x + b.width / 2, y: b.y + b.height / 2 }; })()`);
  console.error('step', st, JSON.stringify(at));
  if (at) { for (const type of ['mousePressed', 'mouseReleased']) await send('Input.dispatchMouseEvent', { type, x: at.x, y: at.y, button: 'left', clickCount: 1 }); await sleep(6000); }
  await shot('step');
  writeFileSync(`${out}/location-step.txt`, await evaluate('location.href'));
}
// One toggle: the first toggleable control in the deep tree, clicked at its centre.
const find = `(() => {
  const want = ['ha-entity-toggle', 'ha-switch', 'hui-tile-card ha-tile-icon', 'ha-tile-icon'];
  const all = [];
  const walk = (n) => { for (const c of n.querySelectorAll('*')) { all.push(c); if (c.shadowRoot) walk(c.shadowRoot); } };
  walk(document);
  const toggles = all.filter((e) => e.localName === 'ha-entity-toggle' || e.localName === 'ha-switch');
  const tiles = all.filter((e) => e.localName === 'hui-tile-card' && /^(light|switch|fan|input_boolean)\\./.test(e._config?.entity || ''));
  let el = null, entity = null, kind = null;
  if (tiles.length) { const t = tiles[0]; entity = t._config.entity; kind = 'tile-icon';
    const icon = (function deep(n) { for (const c of n.querySelectorAll('*')) { if (c.localName === 'ha-tile-icon') return c; if (c.shadowRoot) { const x = deep(c.shadowRoot); if (x) return x; } } return null; })(t.shadowRoot || t);
    el = icon || t; }
  else if (toggles.length) { el = toggles[0]; kind = el.localName; let p = el; while (p && !entity) { entity = p.stateObj?.entity_id || p._config?.entity; p = p.parentNode || p.host; } }
  if (!el) return null;
  const b = el.getBoundingClientRect();
  const ha = document.querySelector('home-assistant');
  return { kind, entity, x: b.x + b.width / 2, y: b.y + b.height / 2, before: entity && ha.hass.states[entity]?.state, nToggles: toggles.length, nTiles: tiles.length };
})()`;
const tgt = await evaluate(find);
let after = null;
if (tgt) {
  if (tgt.y > 600 || tgt.y < 0) { await evaluate(`window.scrollTo(0, ${tgt.y - 300})`); }
  const t2 = await evaluate(find);
  for (const type of ['mousePressed', 'mouseReleased']) await send('Input.dispatchMouseEvent', { type, x: t2.x, y: t2.y, button: 'left', clickCount: 1 });
  await sleep(4000);
  after = await evaluate(`document.querySelector('home-assistant').hass.states[${JSON.stringify(tgt.entity)}]?.state`);
}
writeFileSync(`${out}/toggle.json`, JSON.stringify({ target: tgt, after }));
await shot('toggle');
await takeCov('toggle');
writeFileSync(`${out}/dom-toggle.json`, JSON.stringify(await evaluate(census), null, 1));
writeFileSync(`${out}/requests.txt`, urls.join('\n'));
writeFileSync(`${out}/ws-frames.json`, JSON.stringify(frames));
writeFileSync(`${out}/responses.json`, JSON.stringify(resp.map((r) => ({ ...r, bytes: fin.get(r.id) }))));
console.log(JSON.stringify({ heap: usage, toggle: { tgt, after }, requests: urls.length }));
process.exit(0);
