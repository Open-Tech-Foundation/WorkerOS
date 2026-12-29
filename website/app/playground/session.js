// One running system with bash in a terminal. Everything here is loaded when the
// playground opens, so other pages do not pay for it.

// Made by tools/playground.sh. These files are served as they are: the SDK starts
// its worker and finds its wasm file by relative URLs.
const SDK = "/os/src/index.js";
const ADD = ["bash", "node", "python", "demo"];
const NAME = "playground";
const HOME = "/home";

/** A session that is still saving. The next one must wait for it. */
let closing = Promise.resolve();

/**
 * Start bash in `element`. `report(state, message)` is called with "ready" or
 * "error". `fresh` deletes the saved files first.
 */
export async function startSession(element, report, { fresh = false } = {}) {
  await closing;
  const [{ boot, deleteSaved }, { Terminal }, { FitAddon }] = await Promise.all([
    import(/* @vite-ignore */ new URL(SDK, location.origin).href),
    import("@xterm/xterm"),
    import("@xterm/addon-fit"),
  ]);
  const start = performance.now();
  const { os, saved } = await open(boot, deleteSaved, fresh, (e) => report("ready", `Files are not saved: ${e.message}`));

  const view = new Terminal({
    cursorBlink: true,
    fontFamily: getComputedStyle(element).getPropertyValue("--mono"),
    fontSize: 14,
    theme: { background: "#0b0c0f", foreground: "#e7e9ee", cursor: "#ff8a3d" },
  });
  const fit = new FitAddon();
  view.loadAddon(fit);
  view.open(element);
  fit.fit();

  let stopped = false;
  const save = () => {
    if (document.hidden) os.save().catch(() => {});
  };
  const resized = new ResizeObserver(() => fit.fit());
  const stop = () => {
    if (stopped) return closing;
    stopped = true;
    document.removeEventListener("visibilitychange", save);
    resized.disconnect();
    view.dispose();
    return (closing = os.shutdown().catch(() => {}));
  };

  try {
    await os.fs.mkdir(HOME);
    const shell = await os.terminal({
      command: "/bin/bash",
      args: ["--norc", "-i"],
      cwd: HOME,
      env: { HOME, PS1: "\\w \\$ " },
      cols: view.cols,
      rows: view.rows,
    });
    const type = (data) => shell.write(data).catch(() => {});
    view.onData(type);
    view.onResize(({ cols, rows }) => shell.resize(cols, rows).catch(() => {}));
    resized.observe(element);
    document.addEventListener("visibilitychange", save);
    view.focus();
    show(shell, view, () => stopped).then(
      (code) => stopped || report("ended", `The shell ended with code ${code}. Reload the page to start again.`),
      (e) => stopped || report("error", e.message),
    );

    const time = `Started in ${Math.round(performance.now() - start)} ms.`;
    report("ready", `${time} ${saved ? "Your files are saved in this browser." : "Files are not saved in this tab."}`);
    return {
      stop,
      type(data) {
        view.focus();
        return type(data);
      },
      /** Put files in the home folder, ready to run. */
      async upload(files) {
        const paths = [];
        for (const file of files) {
          const path = `${HOME}/${file.name}`;
          await os.fs.write(path, await file.arrayBuffer(), { mode: 0o755 });
          paths.push(path);
        }
        view.focus();
        return paths;
      },
    };
  } catch (e) {
    stop();
    throw e;
  }
}

/** Start with saved files if possible: another tab may be using them. */
async function open(boot, deleteSaved, fresh, onSaveError) {
  const options = { add: ADD, memory: "512MiB", onSaveError };
  try {
    if (fresh) await deleteSaved(NAME);
    return { os: await boot({ ...options, persist: NAME }), saved: true };
  } catch (e) {
    if (e.code !== "EBUSY" && e.code !== "ENOTSUP") throw e;
    return { os: await boot(options), saved: false };
  }
}

async function show(shell, view, stopped) {
  // Waiting for each write keeps fast programs from filling memory with output.
  for await (const data of shell.output) {
    if (stopped()) break;
    await new Promise((done) => view.write(data, done));
  }
  return (await shell.exited).code;
}
