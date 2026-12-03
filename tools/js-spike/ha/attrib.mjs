// Attribute executed and loaded bytes to original sources through the chunks' source maps.
// node attrib.mjs <exec.json> <hass_frontend dir>
import { readFileSync, existsSync } from 'node:fs';
const [execFile, fe] = process.argv.slice(2);
const ex = JSON.parse(readFileSync(execFile, 'utf8'));
const B64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
const dec = new Int8Array(128).fill(-1); for (let i = 0; i < 64; i++) dec[B64.charCodeAt(i)] = i;
const group = (s) => {
  s = s.replace(/^webpack:\/\/[^/]*\//, '').replace(/^\.\//, '');
  let m;
  { const j = s.lastIndexOf('node_modules/'); if (j >= 0) { const r = s.slice(j + 13).split('/'); return 'npm:' + (r[0].startsWith('@') ? r[0] + '/' + r[1] : r[0]); } }
  if ((m = s.match(/^(?:.*?\/)?src\/(panels\/[^/]+(?:\/[^/]+)?|[^/]+\/[^/]+|[^/]+)/))) return 'src/' + m[1];
  return s.slice(0, 40);
};
const tot = new Map();
const add = (k, a, b) => { const t = tot.get(k) || [0, 0]; t[0] += a; t[1] += b; tot.set(k, t); };
for (const [url, rec] of Object.entries(ex)) {
  const m = url.match(/\/(frontend_latest\/[^?#]+\.js)/); if (!m) continue;
  const file = `${fe}/${m[1]}`; const src = readFileSync(file, 'utf8');
  const paint = new Uint8Array(src.length);
  for (const [s, e, x] of rec.fns.slice().sort((a, b) => a[0] - b[0] || b[1] - a[1])) paint.fill(x, s, e);
  if (!existsSync(file + '.map')) { let e2 = 0; for (const v of paint) e2 += v; add('(no map)', src.length, e2); continue; }
  const map = JSON.parse(readFileSync(file + '.map', 'utf8'));
  const groups = map.sources.map(group);
  const lineStart = [0]; for (let i = 0; i < src.length; i++) if (src.charCodeAt(i) === 10) lineStart.push(i + 1);
  let line = 0, col = 0, srcIdx = 0, pos = 0; const mp = map.mappings;
  let segStart = -1, segSrc = -1;
  const flush = (end) => { if (segStart < 0) return; let e2 = 0; for (let i = segStart; i < end; i++) e2 += paint[i]; add(segSrc >= 0 ? groups[segSrc] : '(unmapped)', end - segStart, e2); };
  let i = 0;
  while (i <= mp.length) {
    const c = mp[i];
    if (c === ';' || i === mp.length) { const end = line + 1 < lineStart.length ? lineStart[line + 1] : src.length; flush(end); segStart = -1; line++; col = 0; i++; continue; }
    if (c === ',') { i++; continue; }
    const vals = []; let v = 0, sh = 0;
    while (i < mp.length && mp[i] !== ',' && mp[i] !== ';') { const d = dec[mp.charCodeAt(i++)]; v += (d & 31) << sh; if (d & 32) sh += 5; else { vals.push(v & 1 ? -(v >>> 1) : v >>> 1); v = 0; sh = 0; } }
    col += vals[0]; const at = lineStart[line] + col;
    flush(at);
    if (vals.length >= 4) { srcIdx += vals[1]; segSrc = srcIdx; } else segSrc = -1;
    segStart = at;
  }
}
const rows = [...tot].sort((a, b) => b[1][1] - a[1][1]);
let L = 0, E = 0; for (const [, [l, e]] of rows) { L += l; E += e; }
console.log(`loaded ${(L / 1024).toFixed(0)} KB, executed ${(E / 1024).toFixed(0)} KB`);
for (const [k, [l, e]] of rows.slice(0, 45)) console.log(`${(e / 1024).toFixed(1)}\t${(l / 1024).toFixed(1)}\t${k}`);
