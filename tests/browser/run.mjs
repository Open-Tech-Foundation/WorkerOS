// Run the page's tests in real browsers: node run.mjs BROWSER[?SET] FOLDERS...
import { mkdtemp } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import * as playwright from "playwright-core";
import { serve } from "./server.mjs";

const [[name, set = ""], ...args] = ((a) => [a[0].split("?"), ...a.slice(1)])(process.argv.slice(2));
const folders = args.map((a) => a.split("=")).sort((a, b) => b[0].length - a[0].length);
const server = await serve(0, folders, (_, size) => {
  globalThis.served += size;
  globalThis.requests++;
}, trouble);
/** Problems that tests ask for: files under /flaky/ fail once, /down/ can go away. */
const failed503 = new Set();
let down = false;
function trouble(req, res) {
  if (req.url === "/go-down") return (down = true), res.end(), true;
  if (req.url.startsWith("/down/") && down) return req.socket.destroy(), true;
  if (!req.url.startsWith("/flaky/") || failed503.has(req.url)) return false;
  failed503.add(req.url);
  return res.writeHead(503).end(), true;
}
const url = `http://localhost:${server.address().port}/?${set}`;
// Private windows do not save files, so use a normal profile.
const profile = await mkdtemp(join(tmpdir(), "profile-"));
const context = await playwright[name].launchPersistentContext(profile, {});
const page = await context.newPage();
page.on("pageerror", (e) => console.log(`${name}: page error: ${e.message}`));
page.on("console", (m) => m.type() === "error" && console.log(`${name}: ${m.text()}`));
const open = async () => {
  await page.goto(url);
  await page.waitForFunction("globalThis.ready");
};
await open();
let failed = 0;
for (const test of await page.evaluate("Object.keys(tests)")) {
  if (test.endsWith("after a reload")) await open();
  const start = Date.now();
  globalThis.served = globalThis.requests = 0;
  const seconds = set ? 240 : 90;
  const limit = new Promise((_, no) => setTimeout(no, seconds * 1000, new Error(`no answer after ${seconds} s`)));
  try {
    const note = await Promise.race([page.evaluate((t) => globalThis.tests[t](), test), limit]);
    console.log(`ok    ${name}: ${test} (${Date.now() - start} ms)${note ? `  ${note}` : ""}${set ? `, ${(globalThis.served / 1e6).toFixed(1)} MB in ${globalThis.requests} requests` : ""}`);
  } catch (e) {
    failed++;
    console.log(`FAIL  ${name}: ${test}\n${e.message.split("\n").slice(0, 8).join("\n")}`);
  }
}
await context.close();
server.close();
process.exit(failed ? 1 : 0);
