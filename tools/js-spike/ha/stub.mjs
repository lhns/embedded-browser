// Executed-only chunks: every function V8 never ran gets an empty body.
// node stub.mjs <exec.json from cov.mjs> <hass_frontend dir> <outdir>
// Writes <outdir>/frontend_latest/<chunk> (stubbed) and <outdir>/list.txt; prints counts.
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import * as acorn from 'acorn';
import * as walk from 'acorn-walk';
const [execFile, fe, out] = process.argv.slice(2);
const ex = JSON.parse(readFileSync(execFile, 'utf8'));
mkdirSync(out + '/frontend_latest', { recursive: true });
const list = [];
let tot = { fns: 0, unexec: 0, matched: 0, unmatched: 0, stubbed: 0, srcIn: 0, srcOut: 0, failed: 0 };
for (const [url, rec] of Object.entries(ex)) {
  const m = url.match(/\/(frontend_latest\/[^?#]+\.js)/);
  if (!m) continue;
  const rel = m[1];
  const src = readFileSync(`${fe}/${rel}`, 'utf8');
  if (src.length !== rec.size) console.error('size mismatch', rel, src.length, rec.size);
  let ast;
  try { ast = acorn.parse(src, { ecmaVersion: 'latest', sourceType: 'module', allowHashBang: true }); }
  catch (e) { console.error('parse', rel, e.message); tot.failed++; writeFileSync(`${out}/${rel}`, src); list.push(rel); continue; }
  const byEnd = new Map();
  walk.full(ast, (n) => { if (n.type === 'FunctionDeclaration' || n.type === 'FunctionExpression' || n.type === 'ArrowFunctionExpression') { const a = byEnd.get(n.end) || []; a.push(n); byEnd.set(n.end, a); } });
  const un = [];
  for (const [s, e, x] of rec.fns) {
    if (s === 0) continue; // module top level
    tot.fns++;
    if (x) continue;
    tot.unexec++;
    const c = byEnd.get(e);
    if (!c) { tot.unmatched++; continue; }
    c.sort((a, b) => Math.abs(a.start - s) - Math.abs(b.start - s));
    tot.matched++;
    un.push(c[0]);
  }
  // Outermost only.
  un.sort((a, b) => a.start - b.start || b.end - a.end);
  const outer = [];
  for (const f of un) { if (outer.length && f.start >= outer[outer.length - 1].start && f.end <= outer[outer.length - 1].end) continue; if (outer.length && outer[outer.length - 1].body === f.body) continue; outer.push(f); }
  let s2 = src;
  for (const f of outer.slice().sort((a, b) => b.body.start - a.body.start)) {
    const b = f.body;
    const rep = b.type === 'BlockStatement' ? '{}' : '0';
    s2 = s2.slice(0, b.start) + rep + s2.slice(b.end);
    tot.stubbed++;
  }
  try { acorn.parse(s2, { ecmaVersion: 'latest', sourceType: 'module' }); } catch (e) { console.error('reparse failed', rel, e.message); s2 = src; tot.failed++; }
  tot.srcIn += src.length; tot.srcOut += s2.length;
  writeFileSync(`${out}/${rel}`, s2);
  list.push(rel);
}
writeFileSync(`${out}/list.txt`, list.join('\n') + '\n');
console.log(JSON.stringify(tot));
