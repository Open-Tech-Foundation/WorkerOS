#!/usr/bin/env -S node --no-warnings
// Runs a wasm32-wasip1 test binary in Node, so tests also cover the wasm build.
// Cargo calls it for `tsr test-wasm`: see .cargo/config.toml.
import { readFile } from 'node:fs/promises';
import { WASI } from 'node:wasi';

const [file, ...args] = process.argv.slice(2);
const wasi = new WASI({ version: 'preview1', args: [file, ...args], preopens: { '/': '/' }, returnOnExit: true });
const { instance } = await WebAssembly.instantiate(await readFile(file), wasi.getImportObject());
process.exitCode = wasi.start(instance);
