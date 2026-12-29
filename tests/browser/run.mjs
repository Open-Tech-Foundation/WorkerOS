// Run the page's tests in real browsers: node run.mjs BROWSER FOLDERS...
import { mkdtemp } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import * as playwright from "playwright-core";
import { serve } from "./server.mjs";

const [name, ...args] = process.argv.slice(2);
const folders = args.map((a) => a.split("=")).sort((a, b) => b[0].length - a[0].length);
const server = await serve(0, folders);
const url = `http://localhost:${server.address().port}/`;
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
  const limit = new Promise((_, no) => setTimeout(no, 90_000, new Error("no answer after 90 s")));
  try {
    const note = await Promise.race([page.evaluate((t) => globalThis.tests[t](), test), limit]);
    console.log(`ok    ${name}: ${test} (${Date.now() - start} ms)${note ? `  ${note}` : ""}`);
  } catch (e) {
    failed++;
    console.log(`FAIL  ${name}: ${test}\n${e.message.split("\n").slice(0, 8).join("\n")}`);
  }
}
await context.close();
server.close();
process.exit(failed ? 1 : 0);
