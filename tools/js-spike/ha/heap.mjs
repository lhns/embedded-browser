// V8 heap snapshot census: self size by kind (code vs objects vs strings), and top retainers
// (dominator tree, Cooper-Harvey-Kennedy). node heap.mjs <file.heapsnapshot>
import { readFileSync } from 'node:fs';
const snap = JSON.parse(readFileSync(process.argv[2], 'utf8'));
const m = snap.snapshot.meta;
const NF = m.node_fields.length, EF = m.edge_fields.length;
const nTypes = m.node_types[0], eTypes = m.edge_types[0];
const nT = m.node_fields.indexOf('type'), nN = m.node_fields.indexOf('name'), nS = m.node_fields.indexOf('self_size'), nE = m.node_fields.indexOf('edge_count');
const eT = m.edge_fields.indexOf('type'), eN = m.edge_fields.indexOf('name_or_index'), eTo = m.edge_fields.indexOf('to_node');
const nodes = snap.nodes, edges = snap.edges, strings = snap.strings;
const N = nodes.length / NF;
const firstEdge = new Uint32Array(N + 1);
for (let i = 0, e = 0; i < N; i++) { firstEdge[i] = e; e += nodes[i * NF + nE] * EF; firstEdge[i + 1] = e; }
const type = (i) => nTypes[nodes[i * NF + nT]];
const name = (i) => strings[nodes[i * NF + nN]];
const self = (i) => nodes[i * NF + nS];
let total = 0;
const byKind = {};
const add = (k, s) => { byKind[k] = (byKind[k] || [0, 0]); byKind[k][0] += s; byKind[k][1]++; };
const byCtor = {};
for (let i = 0; i < N; i++) {
  const t = type(i), s = self(i); total += s;
  let k;
  if (t === 'code') { const n = name(i); k = 'code: ' + (n.startsWith('(') ? n.replace(/\d+/g, '#') : 'other'); }
  else if (t === 'closure') k = 'closures (JSFunction)';
  else if (t === 'string' || t === 'concatenated string' || t === 'sliced string') k = 'strings';
  else if (t === 'hidden' || t === 'object shape') { const n = name(i); k = t + ': ' + (n.startsWith('(') || n.startsWith('system') ? n.replace(/ \/ .*$/, '').replace(/\d+/g, '#').slice(0, 40) : 'other'); }
  else if (t === 'array') { k = 'array: ' + name(i).slice(0, 40); }
  else if (t === 'native') k = 'native: ' + name(i).replace(/ .*$/, '').slice(0, 30);
  else k = t;
  add(k, s);
  if (t === 'object' || t === 'native') { const n = name(i); byCtor[n] = byCtor[n] || [0, 0]; byCtor[n][0] += s; byCtor[n][1]++; }
}
const MB = (b) => (b / 1048576).toFixed(2);
console.log(`nodes ${N}, total self ${MB(total)} MB`);
for (const [k, [s, c]] of Object.entries(byKind).sort((a, b) => b[1][0] - a[1][0]).slice(0, 45)) console.log(`${MB(s)}\t${c}\t${k}`);
console.log('--- objects by constructor (self)');
for (const [k, [s, c]] of Object.entries(byCtor).sort((a, b) => b[1][0] - a[1][0]).slice(0, 30)) console.log(`${MB(s)}\t${c}\t${k.slice(0, 60)}`);

// Dominators over strong edges (skip weak).
const preds = Array.from({ length: N }, () => []);
const isWeak = (e) => eTypes[edges[e + eT]] === 'weak';
for (let i = 0; i < N; i++) for (let e = firstEdge[i]; e < firstEdge[i + 1]; e += EF) { if (isWeak(e)) continue; preds[edges[e + eTo] / NF].push(i); }
// Postorder DFS from root 0.
const order = new Int32Array(N).fill(-1); const post = []; const stack = [[0, firstEdge[0]]]; order[0] = -2;
while (stack.length) {
  const top = stack[stack.length - 1]; const [v] = top; let pushed = false;
  while (top[1] < firstEdge[v + 1]) { const e = top[1]; top[1] += EF; if (isWeak(e)) continue; const w = edges[e + eTo] / NF; if (order[w] === -1) { order[w] = -2; stack.push([w, firstEdge[w]]); pushed = true; break; } }
  if (!pushed) { stack.pop(); order[v] = post.length; post.push(v); }
}
const idom = new Int32Array(N).fill(-1); idom[0] = 0;
const intersect = (a, b) => { while (a !== b) { while (order[a] < order[b]) a = idom[a]; while (order[b] < order[a]) b = idom[b]; } return a; };
let changed = true;
while (changed) { changed = false; for (let k = post.length - 2; k >= 0; k--) { const v = post[k]; let nd = -1; for (const p of preds[v]) { if (order[p] < 0 || idom[p] === -1) continue; nd = nd === -1 ? p : intersect(p, nd); } if (nd !== -1 && idom[v] !== nd) { idom[v] = nd; changed = true; } } }
const ret = new Float64Array(N); for (const v of post) ret[v] += self(v);
for (const v of post) if (v !== 0 && idom[v] >= 0) ret[idom[v]] += ret[v];
console.log(`reachable ${post.length}, retained by root ${MB(ret[0])} MB`);
// Top retainers: largest retained nodes whose dominator is a root-ish node (synthetic/global), and overall.
const cand = [];
for (const v of post) if (v !== 0 && ret[v] > 100000) cand.push(v);
cand.sort((a, b) => ret[b] - ret[a]);
console.log('--- top retained (>100 KB), with dominator');
for (const v of cand.slice(0, 50)) console.log(`${MB(ret[v])}\t${type(v)}\t${name(v).slice(0, 70).replace(/\n/g, ' ')}\t<= ${type(idom[v])}:${name(idom[v]).slice(0, 40)}`);
// JS-side retainers only: objects/closures/arrays, with a property path from their dominator.
const edgeName = (from, to) => { for (let e = firstEdge[from]; e < firstEdge[from + 1]; e += EF) if (edges[e + eTo] / NF === to) { const t = eTypes[edges[e + eT]]; const n = edges[e + eN]; return t === 'element' || t === 'hidden' ? `[${n}]` : strings[n]; } return '?'; };
const js = post.filter((v) => ['object', 'closure', 'array'].includes(type(v)) && ret[v] > 60000 && !/^system \/ Context/.test(name(v)));
js.sort((a, b) => ret[b] - ret[a]);
console.log('--- JS retainers (object/closure/array, >60 KB)');
for (const v of js.slice(0, 60)) { const d = idom[v]; console.log(`${MB(ret[v])}\t${type(v)}:${name(v).slice(0, 50).replace(/\n/g, ' ')}\t<- ${name(d).slice(0, 30).replace(/\n/g, ' ')}.${String(edgeName(d, v)).slice(0, 40)}`); }
