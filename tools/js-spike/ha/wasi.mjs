// Runs the wasm32-wasip1 build of ha_gate (32-bit heap figures) with <dir> mounted at /d:
// node wasi.mjs ha_gate.wasm <dir> code /d /d/list.txt
import { WASI } from 'node:wasi';
import { readFileSync } from 'node:fs';
const [wasm, dir, ...args] = process.argv.slice(2);
const wasi = new WASI({ version: 'preview1', args: ['ha_gate', ...args], preopens: { '/d': dir === '.' ? process.cwd() : dir } });
const { instance } = await WebAssembly.instantiate(readFileSync(wasm), wasi.getImportObject());
wasi.start(instance);
