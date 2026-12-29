// The page's side of WorkerOS: see SPEC.md §8. It holds no system state, only
// messages to and from the worker in engine.js.

export { deleteSaved } from "./store.js";

/** How a request to the system failed. `code` is a name such as "ENOENT". */
export class WorkerOSError extends Error {
  constructor({ message, code }) {
    super(message);
    this.name = "WorkerOSError";
    this.code = code;
  }
}

const SIGNALS = { SIGHUP: 1, SIGINT: 2, SIGQUIT: 3, SIGKILL: 9, SIGUSR1: 10, SIGUSR2: 12, SIGTERM: 15, SIGCONT: 18, SIGSTOP: 19 };
const PATH = "/usr/local/bin:/usr/bin:/bin";

/** "1GiB", "512 MB" or a number of MiB. */
function mebibytes(size) {
  if (typeof size === "number" && size > 0) return Math.floor(size);
  const [, n, unit] = /^\s*(\d+(?:\.\d+)?)\s*([MG])i?B?\s*$/i.exec(size) ?? [];
  if (!n) throw new TypeError(`memory: cannot understand "${size}"`);
  return Math.floor(n * (unit.toUpperCase() === "G" ? 1024 : 1));
}

const bytes = (data) => {
  if (typeof data === "string") return new TextEncoder().encode(data);
  if (data instanceof ArrayBuffer) return new Uint8Array(data);
  if (ArrayBuffer.isView(data)) return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
  throw new TypeError("expected text or bytes");
};

let compiled;
/** Compile the kernel once per page, however many systems it starts. */
const compile = (url) =>
  (compiled ??= fetch(url).then(async (r) => {
    if (!r.ok) throw new Error(`${url}: ${r.status}`);
    // Not compileStreaming: it needs the right content type from the server.
    return WebAssembly.compile(await r.arrayBuffer());
  }).catch((e) => {
    compiled = undefined;
    throw e;
  }));

/** An add-on's name, or the URL of a folder made by `workeros image`. */
const locate = (addOn, folder) =>
  /^[\w-][\w.-]*$/.test(addOn) ? new URL(`${addOn}/`, folder).href : new URL(addOn, document.baseURI).href;

/** Start a system. */
export async function boot(options = {}) {
  const { add = [], memory = "1GiB", processes = 1000, persist, trace = false, onLog, onSaveError } = options;
  const module = await compile(options.wasm ?? new URL("../workeros.wasm", import.meta.url));
  const base = new URL(options.base ?? new URL("../base/", import.meta.url), document.baseURI).href;
  const folder = new URL(options.addOns ?? new URL("../add-ons/", import.meta.url), document.baseURI);
  const os = new WorkerOS(onLog, onSaveError);
  try {
    await os._ask("boot", {
      module,
      memory: mebibytes(memory),
      processes,
      persist,
      trace,
      images: [base, ...add.map((a) => locate(String(a), folder))],
    });
  } catch (e) {
    os._stop(e);
    throw e;
  }
  return os;
}

export class WorkerOS {
  #worker = new Worker(new URL("./engine.js", import.meta.url), { type: "module", name: "workeros" });
  #waiting = new Map();
  #programs = new Map();
  #early = new Map();
  #next = 1;
  #stopped = null;
  #down = new Error("this system was shut down");

  constructor(onLog = (line) => console.warn(`[workeros] ${line}`), onSaveError = (e) => console.error("[workeros] cannot save files:", e)) {
    this.#worker.onmessage = ({ data }) => {
      if (data.event === "log") return onLog(data.line);
      if (data.event === "save-failed") return onSaveError(new Error(data.message));
      if (data.event === "exited") {
        // A program can end before the answer to `spawn` is processed.
        const done = this.#programs.get(data.pid);
        if (done) done(data.exit);
        else this.#early.set(data.pid, data.exit);
        this.#programs.delete(data.pid);
        return;
      }
      const w = this.#waiting.get(data.id);
      this.#waiting.delete(data.id);
      if (data.error) w?.reject(new WorkerOSError(data.error));
      else w?.resolve(data.result);
    };
    this.#worker.onerror = (e) => {
      e.preventDefault();
      this._stop(new Error(`WorkerOS stopped working: ${e.message ?? "the worker could not start"}`));
    };

    const ask = (op, args) => this._ask(op, args);
    /** Files. Paths are absolute. */
    this.fs = {
      read: (path) => ask("readFile", { path }),
      readText: async (path) => new TextDecoder().decode(await ask("readFile", { path })),
      /** Creates or replaces a file. */
      write: (path, data, { mode = 0 } = {}) => ask("writeFile", { path, data: bytes(data), mode }),
      stat: (path) => ask("stat", { path }),
      lstat: (path) => ask("lstat", { path }),
      list: (path) => ask("list", { path }),
      /** Creates parents too. An existing directory is not an error. */
      mkdir: (path) => ask("mkdir", { path }),
      /** Removes a file, or a directory with everything in it. */
      remove: (path) => ask("remove", { path }),
      rename: (path, to) => ask("rename", { path, to }),
      symlink: (target, path) => ask("symlink", { path, target }),
      readlink: (path) => ask("readlink", { path }),
      chmod: (path, mode) => ask("chmod", { path, mode }),
    };
  }

  _ask(op, args) {
    if (this.#stopped) return Promise.reject(this.#stopped);
    return new Promise((resolve, reject) => {
      const id = this.#next++;
      this.#waiting.set(id, { resolve, reject });
      this.#worker.postMessage({ id, op, ...args });
    });
  }

  _stop(error) {
    if (this.#stopped) return;
    this.#stopped = error;
    this.#worker.terminate();
    for (const w of this.#waiting.values()) w.reject(error);
    this.#waiting.clear();
    for (const done of this.#programs.values()) done({ code: 137, signal: 9, reason: "shutdown" });
    this.#programs.clear();
  }

  async #start(argv, { cwd = "/", env = {}, timeout = 0 } = {}, size) {
    const all = { PATH, HOME: "/", LANG: "C.UTF-8", ...(size && { TERM: "xterm-256color" }), ...env };
    const pid = await this._ask("spawn", {
      argv: argv.map(String),
      env: Object.entries(all).filter(([, v]) => v != null).map(([k, v]) => `${k}=${v}`),
      cwd,
      timeout,
      ...size,
    });
    const exited = new Promise((resolve) => {
      const early = this.#early.get(pid);
      this.#early.delete(pid);
      if (early) resolve(early);
      else this.#programs.set(pid, resolve);
    });
    return { pid, exited };
  }

  #output(pid, stream) {
    const s = new ReadableStream(
      {
        // One request per piece: the program waits when nobody reads.
        pull: async (c) => {
          // After `shutdown` there is no more output, which is not an error.
          const data = await this._ask("read", { pid, stream }).catch((e) => {
            if (e !== this.#down) throw e;
          });
          if (data) c.enqueue(data);
          else c.close();
        },
        cancel: () => (this.#stopped ? undefined : this._ask("closeOutput", { pid, stream })),
      },
      { highWaterMark: 0 },
    );
    // Safari only learned `for await` on streams recently.
    if (!s[Symbol.asyncIterator]) {
      s[Symbol.asyncIterator] = async function* () {
        const reader = this.getReader();
        try {
          for (let r; !(r = await reader.read()).done; ) yield r.value;
        } finally {
          await reader.cancel();
        }
      };
    }
    return s;
  }

  #controls(pid) {
    return {
      pid,
      /** Signal the program and what it started. Returns false if it had ended. */
      kill: (signal = "SIGTERM") => {
        const n = SIGNALS[signal] ?? signal;
        if (!Number.isInteger(n) || n < 1 || n > 64) throw new TypeError(`unknown signal ${signal}`);
        return this._ask("signal", { pid, signal: n });
      },
      write: (data) => this._ask("write", { pid, data: bytes(data) }),
    };
  }

  /**
   * Start a program with separate input, output and errors. Read both outputs, or
   * cancel them: a program waits when its output is not read.
   */
  async spawn(command, args = [], options = {}) {
    const { pid, exited } = await this.#start([command, ...args], options);
    const controls = this.#controls(pid);
    return {
      ...controls,
      exited,
      stdout: this.#output(pid, 0),
      stderr: this.#output(pid, 1),
      stdin: new WritableStream({
        write: (data) => controls.write(data),
        close: () => this._ask("closeInput", { pid }),
        abort: () => this._ask("closeInput", { pid }),
      }),
    };
  }

  /** Run a program to its end and return everything it printed, as text. */
  async exec(command, args = [], { input = "", ...options } = {}) {
    const p = await this.spawn(command, args, options);
    const feed = async () => {
      const w = p.stdin.getWriter();
      // A program may end without reading all of its input.
      try {
        if (input.length || input.byteLength) await w.write(input);
        await w.close();
      } catch (e) {
        if (e.code !== "EPIPE" && e.code !== "ESRCH") throw e;
      }
    };
    const text = (stream) => new Response(stream).text();
    const [stdout, stderr, exit] = await Promise.all([text(p.stdout), text(p.stderr), p.exited, feed()]);
    return { ...exit, stdout, stderr };
  }

  /** Start a program, by default a shell, in a terminal. */
  async terminal({ cols = 80, rows = 24, command = "/bin/sh", args = [], ...options } = {}) {
    const { pid, exited } = await this.#start([command, ...args], options, { columns: cols, rows });
    return {
      ...this.#controls(pid),
      exited,
      output: this.#output(pid, 0),
      resize: (columns, rows) => this._ask("resize", { pid, columns, rows }),
    };
  }

  /** Save files now. Without this they are saved within about a second. */
  save() {
    return this._ask("save");
  }

  /** Memory in use by programs, in bytes, and how many run. */
  usage() {
    return this._ask("usage");
  }

  /** Save files and stop everything. */
  async shutdown() {
    if (this.#stopped) return;
    try {
      await this._ask("shutdown");
    } finally {
      this._stop(this.#down);
    }
  }
}
