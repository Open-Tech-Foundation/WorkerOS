// Runs a wasm32-wasip1 test binary in Node, so tests also cover the wasm build:
//   CARGO_TARGET_WASM32_WASIP1_RUNNER="node $PWD/tests/toolchain/wasi-run.mjs" \
//     cargo test --release -p workeros-cpu --target wasm32-wasip1
import { readFile } from 'node:fs/promises';
import { WASI } from 'node:wasi';

const [file, ...args] = process.argv.slice(2);
const wasi = new WASI({ version: 'preview1', args: [file, ...args], preopens: { '/': '/' }, returnOnExit: true });
const { instance } = await WebAssembly.instantiate(await readFile(file), wasi.getImportObject());
process.exitCode = wasi.start(instance);
