// Run the wasm32-wasip1 build of `measure` under Node's WASI, with the repo mounted at /repo.
// Usage: node tools/measure/wasi-run.mjs <measure.wasm> <args...>   (run from the repo root)
import { readFile } from "node:fs/promises";
import { WASI } from "node:wasi";

const [wasmPath, ...args] = process.argv.slice(2);
const wasi = new WASI({
  version: "preview1",
  args: ["measure", ...args],
  // ha-fit's switches (HA_FIT_TRACE, HA_FIT_PROBE) reach the run.
  env: Object.fromEntries(Object.entries(process.env).filter(([k]) => k.startsWith("HA_FIT_"))),
  // ha-fit's tapes and scratch folders live outside the repo: HA_FIT_DATA is seen as /data.
  preopens: process.env.HA_FIT_DATA
    ? { "/repo": process.cwd(), "/data": process.env.HA_FIT_DATA }
    : { "/repo": process.cwd() },
});
const module = await WebAssembly.compile(await readFile(wasmPath));
const instance = await WebAssembly.instantiate(module, wasi.getImportObject());
process.exitCode = wasi.start(instance);
