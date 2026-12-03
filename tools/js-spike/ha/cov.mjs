// Executed-source census from precise coverage snapshots (union).
// node cov.mjs <out.json> <cov1.json> [<cov2.json> ...]
// Prints per-chunk executed bytes; writes <out.json> {url: {size, ranges:[[s,e,executed]...]}}.
import { readFileSync, writeFileSync } from 'node:fs';
const [outFile, ...covs] = process.argv.slice(2);
const scripts = new Map(); // url -> {source, fns: Map(key -> {s,e,exec})}
for (const f of covs) {
  for (const sc of JSON.parse(readFileSync(f, 'utf8'))) {
    const url = sc.url || `inline:${sc.scriptId}`;
    if (!url.startsWith('http')) continue; // our own evaluate() calls
    let rec = scripts.get(url);
    if (!rec) { rec = { source: sc.source, fns: new Map() }; scripts.set(url, rec); }
    if (!rec.source && sc.source) rec.source = sc.source;
    for (const fn of sc.functions) {
      const r = fn.ranges[0];
      const k = r.startOffset + ':' + r.endOffset;
      const exec = fn.ranges[0].count > 0;
      const old = rec.fns.get(k);
      rec.fns.set(k, { s: r.startOffset, e: r.endOffset, exec: exec || (old && old.exec), name: fn.functionName });
    }
  }
}
const rows = [];
const outJ = {};
for (const [url, rec] of scripts) {
  const n = rec.source ? rec.source.length : Math.max(...[...rec.fns.values()].map((f) => f.e));
  const paint = new Uint8Array(n);
  const fns = [...rec.fns.values()].sort((a, b) => a.s - b.s || b.e - a.e);
  for (const f of fns) paint.fill(f.exec ? 1 : 0, f.s, f.e);
  let ex = 0; for (let i = 0; i < n; i++) ex += paint[i];
  const top = fns.filter((f) => f.s === 0);
  const nonTopExec = fns.filter((f) => f.s !== 0 && f.exec).length;
  rows.push({ url, size: n, exec: ex, fns: fns.length, fnsExec: fns.filter((f) => f.exec).length, nonTopExec });
  outJ[url] = { size: n, fns: fns.map((f) => [f.s, f.e, f.exec ? 1 : 0]) };
}
writeFileSync(outFile, JSON.stringify(outJ));
rows.sort((a, b) => b.exec - a.exec);
const sum = (k, rs = rows) => rs.reduce((a, r) => a + r[k], 0);
const fe = rows.filter((r) => r.url.includes('/frontend_latest/'));
const KB = (b) => (b / 1024).toFixed(1);
console.log(`scripts ${rows.length} (frontend_latest ${fe.length}); touched beyond top level ${rows.filter((r) => r.nonTopExec > 0).length} (frontend_latest ${fe.filter((r) => r.nonTopExec > 0).length})`);
console.log(`source ${KB(sum('size'))} KB, executed ${KB(sum('exec'))} KB (${(100 * sum('exec') / sum('size')).toFixed(1)} %); functions ${sum('fns')}, executed ${sum('fnsExec')}`);
console.log(`frontend_latest: source ${KB(sum('size', fe))} KB, executed ${KB(sum('exec', fe))} KB; functions ${sum('fns', fe)}, executed ${sum('fnsExec', fe)}`);
for (const r of rows) console.log([KB(r.exec), KB(r.size), (100 * r.exec / r.size).toFixed(0) + '%', r.fnsExec + '/' + r.fns, r.url.replace(/^https?:\/\/[^/]+\//, '')].join('\t'));
