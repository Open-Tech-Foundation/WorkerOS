// Modules, standard input and npm's own requirements.
import { createInterface } from "node:readline";
import { createRequire } from "node:module";
import { AsyncLocalStorage } from "node:async_hooks";
import assert from "node:assert";
const lines = [];
for await (const l of createInterface({ input: process.stdin })) lines.push(l);
console.log(lines);
const { default: five } = await import("data:text/javascript,export default 5");
console.log(five, createRequire(import.meta.url)("path").join("a", "..", "b"));
assert.throws(() => assert.deepEqual([1], [2]));
const store = new AsyncLocalStorage();
await store.run(7, async () => { await null; console.log(store.getStore()); });
console.error("not compared");
process.exitCode = 3;
