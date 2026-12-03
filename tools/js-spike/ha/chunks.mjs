// Route A spike (docs/js/home-assistant.md): which chunks HA's own frontend loads for a dashboard.
// node chunks.mjs <url> <out-prefix> <wait-ms>: loads url in a headless Chrome already listening on
// port 9333 (--remote-debugging-port=9333), waits, writes <prefix>.png and <prefix>.txt (every URL
// requested) and prints the V8 heap after a GC.
import { writeFileSync } from 'node:fs';
const [url, out, wait] = process.argv.slice(2);
const tabs = await (await fetch('http://127.0.0.1:9333/json/new?about:blank', { method: 'PUT' })).json();
const ws = new WebSocket(tabs.webSocketDebuggerUrl);
let id = 0; const pend = new Map(); const urls = new Set();
const send = (method, params = {}) => new Promise((res) => { const i = ++id; pend.set(i, res); ws.send(JSON.stringify({ id: i, method, params })); });
ws.onmessage = (ev) => { const m = JSON.parse(ev.data); if (m.id && pend.has(m.id)) { pend.get(m.id)(m.result); pend.delete(m.id); } else if (m.method === 'Network.requestWillBeSent') urls.add(m.params.request.url); };
await new Promise((r) => (ws.onopen = r));
await send('Network.enable'); await send('Page.enable'); await send('Performance.enable');
await send('Emulation.setDeviceMetricsOverride', { width: 1024, height: 600, deviceScaleFactor: 1, mobile: false });
await send('Page.navigate', { url });
await new Promise((r) => setTimeout(r, Number(wait)));
await send('HeapProfiler.collectGarbage');
const heap = await send('Runtime.getHeapUsage');
const shot = await send('Page.captureScreenshot', { format: 'png' });
writeFileSync(out + '.png', Buffer.from(shot.data, 'base64'));
writeFileSync(out + '.txt', [...urls].join('\n'));
console.log(JSON.stringify({ heapUsed: heap.usedSize, heapTotal: heap.totalSize, requests: urls.size }));
process.exit(0);
