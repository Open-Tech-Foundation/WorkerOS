// Test the built website in a real browser: node site.mjs BROWSER DIST [SCREENSHOTS]
import { mkdtemp, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import * as playwright from "playwright-core";
import { serve } from "./server.mjs";

const [name, dist, shots] = process.argv.slice(2);
const server = await serve(0, [["/", dist]]);
const url = `http://localhost:${server.address().port}`;
const dir = await mkdtemp(join(tmpdir(), "site-"));
const context = await playwright[name].launchPersistentContext(dir, { viewport: { width: 1200, height: 700 } });
const problems = [];
const open = async (path) => {
  const page = await context.newPage();
  page.on("pageerror", (e) => problems.push(`${path}: ${e.message}`));
  page.on("console", (m) => m.type() === "error" && problems.push(`${path}: ${m.text()}`));
  page.on("response", (r) => r.status() >= 400 && problems.push(`${r.status()} ${r.url()}`));
  await page.goto(url + path);
  return page;
};
const see = (page, text) => page.waitForFunction((t) => document.querySelector(".xterm-rows")?.innerText.replaceAll("\u00a0", " ").includes(t), text, { timeout: 90_000 });
const status = (page, text) => page.waitForFunction((t) => document.querySelector(".pg-status")?.textContent.includes(t), text, { timeout: 30_000 });
const step = async (what, f) => {
  const start = Date.now();
  await f();
  console.log(`ok    ${name}: ${what} (${Date.now() - start} ms)`);
};
const shot = (page, what) => shots && page.screenshot({ path: join(shots, `${name}-${what}.png`) });

try {
  const page = await open("/");
  // Playwright's WebKit for Linux cannot save files. Safari can.
  const saves = await page.evaluate(() => Boolean(navigator.storage?.getDirectory));
  await step("home page and docs", async () => {
    await page.getByRole("heading", { name: /Unix-like OS/ }).waitFor();
    await shot(page, "home");
    await page.getByRole("link", { name: "Read the docs" }).click();
    await page.getByRole("heading", { name: "WorkerOS", level: 1 }).waitFor();
    await shot(page, "docs");
    await page.getByRole("link", { name: "Architecture" }).first().click();
    await page.getByRole("heading", { name: "Architecture", level: 1 }).waitFor();
  });
  await step("playground: start and examples", async () => {
    await page.getByRole("link", { name: "Playground" }).first().click();
    await status(page, saves ? "Your files are saved" : "Files are not saved");
    await page.getByRole("button", { name: "primes 20" }).click();
    await see(page, "\n71\n");
    await page.getByRole("button", { name: /sort/ }).click();
    await see(page, "\n1\n2\n3\n");
    await page.getByRole("button", { name: /jobs/ }).click();
    await see(page, "\ndone\n");
    await shot(page, "playground");
    await page.getByRole("button", { name: /^python3/ }).click();
    await see(page, "\n1267650600228229401496703205376\n");
    await page.getByRole("button", { name: /^node/ }).click();
    await see(page, "\nv26.");
    const fits = await page.evaluate(() => document.documentElement.scrollHeight <= innerHeight && document.querySelector(".xterm-screen").getBoundingClientRect().bottom <= innerHeight);
    if (!fits) throw new Error("the terminal does not fit the window");
  });
  await step("playground: add a file", async () => {
    await writeFile(join(dir, "hello world.sh"), '#!/bin/sh\necho "added $((40 + 2))"\n');
    await page.locator("input[type=file]").setInputFiles(join(dir, "hello world.sh"));
    await status(page, "Added /home/hello world.sh");
    await page.keyboard.type("clear 2>/dev/null; ./hello*\n");
    await see(page, "added 42");
    await page.keyboard.type("uname -m | grep -c arch\n");
    await see(page, "\n1\n");
  });
  await step("playground: leave, come back, reload", async () => {
    await page.getByRole("link", { name: "Docs" }).first().click();
    await page.getByRole("heading", { name: "WorkerOS", level: 1 }).waitFor();
    await page.goBack();
    await status(page, "Started");
    for (const reload of [false, true]) {
      if (reload) {
        await page.reload();
        await status(page, "Started");
      }
      await page.keyboard.type("ls; echo end$((1+1))\n");
      await see(page, "end2");
      const kept = (await page.locator(".xterm-rows").innerText()).replaceAll("\u00a0", " ").includes("hello world.sh");
      if (kept !== saves) throw new Error(`files kept: ${kept}, reload: ${reload}`);
    }
  });
  await step("playground: second tab, and reset", async () => {
    const second = await open("/playground");
    await status(second, "Files are not saved in this tab");
    await second.close();
    await page.bringToFront();
    page.once("dialog", (d) => d.accept());
    await page.getByRole("button", { name: "Reset" }).click();
    await status(page, "Starting");
    await status(page, saves ? "Your files are saved" : "Files are not saved");
    await page.keyboard.type("ls; echo end$((1+2)); exit 3\n");
    await status(page, "The shell ended with code 3");
    if ((await page.locator(".xterm-rows").innerText()).includes("world.sh")) throw new Error("reset kept files");
  });
  await step("playground: light theme on a phone", async () => {
    await page.setViewportSize({ width: 380, height: 700 });
    await page.evaluate(() => localStorage.setItem("theme", "light"));
    await page.reload();
    await status(page, "Started");
    await shot(page, "phone");
    if (await page.evaluate(() => document.documentElement.scrollWidth > innerWidth)) throw new Error("wider than the screen");
  });
} catch (e) {
  problems.push(e.message);
  await shot(context.pages().at(-1), "failure");
}
for (const p of problems) console.log(`FAIL  ${name}: ${p}`);
await context.close();
server.close();
process.exit(problems.length ? 1 : 0);
