// V8 heap snapshot: self size of code-side nodes by V8 type (BytecodeArray, FeedbackVector, ...).
// node heap_code.mjs <file.heapsnapshot>
import { readFileSync } from 'node:fs';
const snap = JSON.parse(readFileSync(process.argv[2], 'utf8'));
const m = snap.snapshot.meta; const NF = m.node_fields.length; const nTypes = m.node_types[0];
const [nT, nN, nS] = ['type','name','self_size'].map(f => m.node_fields.indexOf(f));
const g = {}; const N = snap.nodes.length / NF;
for (let i = 0; i < N; i++) { const t = nTypes[snap.nodes[i*NF+nT]]; if (t !== 'code' && t !== 'hidden' && t!=='object shape' && t!=='array') continue; let n = snap.strings[snap.nodes[i*NF+nN]]; n = t + ' | ' + n.replace(/ \/ .*$/, (x)=> x.length>40? x.slice(0,40):x).replace(/@\d+/g,'').replace(/\d+/g,'#').slice(0,60); g[n] = g[n] || [0,0]; g[n][0] += snap.nodes[i*NF+nS]; g[n][1]++; }
for (const [k,[s,c]] of Object.entries(g).sort((a,b)=>b[1][0]-a[1][0]).slice(0,40)) console.log((s/1048576).toFixed(2)+'\t'+c+'\t'+k);
