// bash in a browser tab. Files are saved, so they are still there after a reload.
import { boot } from "/sdk/src/index.js";
import { Terminal } from "/xterm/lib/xterm.mjs";
import { FitAddon } from "/xterm-fit/lib/addon-fit.mjs";

const status = document.querySelector("#status");
const view = new Terminal({ cursorBlink: true });
const fit = new FitAddon();
view.loadAddon(fit);
view.open(document.querySelector("#terminal"));
fit.fit();

try {
  const start = performance.now();
  const os = await boot({ image: "/image", persist: "terminal-demo" });
  await os.fs.mkdir("/home");
  const shell = await os.terminal({
    command: "/bin/bash",
    args: ["--norc", "-i"],
    cwd: "/home",
    env: { HOME: "/home", PS1: "\\w \\$ " },
    cols: view.cols,
    rows: view.rows,
  });
  status.textContent = `Started in ${Math.round(performance.now() - start)} ms. Files are saved in this browser.`;
  view.onData((data) => shell.write(data).catch(() => {}));
  view.onResize(({ cols, rows }) => shell.resize(cols, rows));
  new ResizeObserver(() => fit.fit()).observe(view.element.parentElement);
  view.focus();
  // Waiting for `write` keeps fast programs from filling memory with output.
  for await (const data of shell.output) await new Promise((done) => view.write(data, done));
  const { code } = await shell.exited;
  await os.shutdown();
  status.textContent = `The shell ended with code ${code}. Reload to start again.`;
} catch (e) {
  status.textContent = `Error: ${e.message}`;
}
