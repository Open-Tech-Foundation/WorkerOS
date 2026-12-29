// The JavaScript engine: code is made, optimised, thrown away and made again.
let s = 0;
for (let i = 0; i < 1.5e6; i++) s = (s * 31 + i) | 0;
console.log("loop", s);
const add = (a, b) => a + b;
let t = 0;
for (let i = 0; i < 60000; i++) t = add(t, i);
console.log(t, add("a", 1), add(0.5, 1), add([1], {})); // other types undo the optimised code
let made = 0;
for (let i = 0; i < 1500; i++) made += new Function("x", `let r = ${i}; for (let k = 0; k < 40; k++) r += x * k; return r`)(i);
console.log("functions", made);
let kept;
for (let i = 0; i < 25; i++) kept = Array.from({ length: 10000 }, (_, j) => ({ j, s: "a" + j }));
console.log("collected", kept.length, kept.at(-1));
class A { #x = 1; get x() { return this.#x; } static make() { return new this(); } }
function* g() { for (const x of [1, 2, 3]) yield x ** 2; }
console.log(A.make().x, [...g()], 2n ** 100n, /(?<y>\d{4})-(?<m>\d\d)/u.exec("on 2024-05").groups.y);
console.log([3, 1, 2].toSorted(), 0.1 + 0.2, (1234.5678).toFixed(2), Math.sin(1), Math.fround(1.1), 1 / 3, 5e-324, 2 ** 53);
console.log(Math.round(-0.5), Math.floor(-1.5), Math.trunc(1e10 / 3), (-7) % 3, 1e21 | 0, -1 >>> 28, parseFloat("1e-7"));
console.log(new Intl.NumberFormat("de").format(1234567.891), new Date(0).toISOString(), "é".normalize("NFD").length);
console.log(JSON.stringify({ a: [1, { b: "\u2028" }] }), structuredClone(new Map([[1, { a: 1 }]])), [..."a😀"].length);
try { null.x; } catch (e) { console.log(e.name); }
try { (function f() { f(); })(); } catch (e) { console.log(e.name); }
(async () => {
  const order = [];
  setTimeout(() => order.push("timeout"));
  setImmediate(() => order.push("immediate"));
  process.nextTick(() => order.push("tick"));
  await null;
  order.push("promise");
  await new Promise((r) => setTimeout(r, 20));
  console.log(order.slice(0, 2), order.length);
  if (typeof WebAssembly === "undefined") return; // with --jitless
  const add = "AGFzbQEAAAABBwFgAn9/AX8DAgEABwcBA2FkZAAACgkBBwAgACABags="; // (a, b) => a + b
  const { instance } = await WebAssembly.instantiate(Buffer.from(add, "base64"));
  console.log("wasm", instance.exports.add(2, 3));
})();
