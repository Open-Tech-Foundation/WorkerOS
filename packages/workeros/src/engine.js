// The worker that runs the kernel and all programs.
//
// It runs programs in short turns and handles messages from the page in between.
// Requests are { id, op, ...arguments } and get { id, result } or { id, error }.

import { Image } from "./image.js";
import { hex, Store } from "./store.js";

/** Instructions per turn: a few milliseconds, so that input is handled quickly. */
const TURN = 400_000;
/** Wait this long after a change before saving, to save many changes at once. */
const SAVE_DELAY = 500;
const NOT_LOADED = -1000;
const READ_MAX = 64 << 10;

let wasm; // the exports
let store = null;
let images = [];
let savedGeneration = -1;
let saveTimer = 0;
let saveError = null;
/** pid → { reads: [out, err], writes: [], ended, timer, timedOut } */
const programs = new Map();

const encoder = new TextEncoder();
const decoder = new TextDecoder();

// ---- calling the kernel ----

const memory = (at, length) => new Uint8Array(wasm.memory.buffer, at, length);
/** Output that ends in a zero byte. */
const text = (max, from = 0) => decoder.decode(output(max).subarray(from)).split("\0")[0];
const input = (bytes) => memory(wasm.wos_in(bytes.length), bytes.length).set(bytes);
const output = (length) => memory(wasm.wos_out(), length).slice();

/** Join text, bytes and lists into length-prefixed fields. */
function fields(...values) {
  const parts = values.map((v) => (typeof v === "string" ? encoder.encode(v) : Array.isArray(v) ? fields(...v) : v));
  const all = new Uint8Array(parts.reduce((n, p) => n + 4 + p.length, 0));
  const view = new DataView(all.buffer);
  let at = 0;
  for (const p of parts) {
    view.setUint32(at, p.length, true);
    all.set(p, at + 4);
    at += 4 + p.length;
  }
  return all;
}

class KernelError extends Error {
  constructor(code, subject) {
    super(subject ? `${code}: ${subject}` : code);
    this.code = code;
  }
}

/** Turn a negative result into an error. Its name is the output. */
function check(n, subject) {
  if (n < 0) throw new KernelError(text(32), subject);
  return n;
}

function hash(bytes) {
  input(bytes);
  return output(wasm.wos_hash());
}

const hashes = (bytes) => Array.from({ length: bytes.length / 32 }, (_, i) => bytes.subarray(i * 32, i * 32 + 32));

// ---- contents on demand ----

function loadChunk(bytes) {
  input(bytes);
  return hex(output(wasm.wos_load_chunk()));
}

/** Load the contents programs wait for: saved ones at once, others from an image. */
async function loadWanted() {
  const all = hashes(output(wasm.wos_wanted()));
  if (!all.length) return;
  const others = all.map((h) => inFlight.get(hex(h))).filter(Boolean);
  const wanted = all.filter((h) => !inFlight.has(hex(h)));
  const mine = wanted.length ? loadChunks(wanted) : null;
  for (const h of wanted) inFlight.set(hex(h), mine);
  await Promise.all([mine, ...others]);
}

/** Contents being loaded: name → promise. */
const inFlight = new Map();

async function loadChunks(wanted) {
  const got = new Set();
  const byImage = new Map();
  for (const h of wanted) {
    const name = hex(h);
    const saved = store?.read(name);
    if (saved) got.add(loadChunk(saved));
    else {
      const image = images.find((i) => i.has(name));
      if (image) byImage.set(image, [...(byImage.get(image) ?? []), name]);
    }
  }
  await null; // after the caller noted what is in flight
  if (byImage.size) {
    const add = (bytes) => got.add(loadChunk(bytes));
    const jobs = [...byImage].map(([image, names]) => image.load(names, add));
    for (const r of await Promise.allSettled(jobs)) {
      if (r.status === "rejected") console.error("[workeros] cannot load files:", r.reason);
    }
  }
  for (const h of wanted) inFlight.delete(hex(h));
  const failed = wanted.filter((h) => !got.has(hex(h)));
  const bytes = new Uint8Array(failed.length * 32);
  failed.forEach((h, i) => bytes.set(h, i * 32));
  input(bytes);
  wasm.wos_loaded();
  wake();
}

/** Repeat a call until the contents it needs are loaded. */
async function whenLoaded(call) {
  for (;;) {
    const n = call();
    if (n !== NOT_LOADED) return n;
    await loadWanted();
  }
}

// ---- saving ----

function save() {
  clearTimeout(saveTimer);
  saveTimer = 0;
  const generation = wasm.wos_generation();
  if (!store || generation === savedGeneration) return;
  const root = output(wasm.wos_layer());
  // Changed files get their own copy of contents from an image, so that they
  // survive a new version of it. What was never loaded can only stay there.
  const loaded = (h) => {
    input(h);
    return wasm.wos_chunk() >= 0;
  };
  const used = hashes(output(wasm.wos_layer_chunks())).filter((h) => {
    const name = hex(h);
    return store.has(name) || !images.some((i) => i.has(name)) || loaded(h);
  });
  try {
    store.save(root, used, (h) => {
      input(h);
      return output(check(wasm.wos_chunk()));
    });
    savedGeneration = generation;
    saveError = null;
    wasm.wos_saved(generation);
    wake();
  } catch (e) {
    // Report each problem once, and keep trying.
    if (saveError !== e.message) postMessage({ event: "save-failed", message: e.message });
    saveError = e.message;
    throw e;
  }
}

function trySave() {
  try {
    save();
  } catch {
    // Already reported.
  }
}

// ---- running ----

let awake = false;
let sleepTimer = 0;
const turns = new MessageChannel();
turns.port1.onmessage = () => {
  awake = false;
  turn();
};

/** Run programs soon. Timers would be delayed by the browser, messages are not. */
function wake() {
  if (!awake) {
    awake = true;
    turns.port2.postMessage(0);
  }
}

function turn() {
  clearTimeout(sleepTimer);
  const wait = wasm.wos_run(TURN);
  if (wasm.wos_save_wanted()) {
    if (saveError) saveTimer ||= setTimeout(trySave, SAVE_DELAY);
    else trySave();
  }
  loadWanted();
  for (const [pid, p] of programs) transfer(pid, p);
  finish();
  if (store && !saveTimer && wasm.wos_generation() !== savedGeneration) {
    saveTimer = setTimeout(trySave, SAVE_DELAY);
  }
  if (wait < 0) wake();
  else if (wait !== Infinity && !awake) sleepTimer = setTimeout(wake, Math.min(wait, 2 ** 31 - 1));
}

/** Move output to waiting readers, and waiting input to the program. */
function transfer(pid, p) {
  let moved = false;
  p.reads.forEach((answer, i) => {
    if (!answer) return;
    const n = wasm.wos_read(pid, i, READ_MAX);
    if (n === -1) return;
    p.reads[i] = null;
    if (n < 0) p.closed[i] = true;
    answer(n < 0 ? null : output(n));
    moved = true;
  });
  while (p.writes.length) {
    const w = p.writes[0];
    input(w.data);
    const n = wasm.wos_write(pid);
    if (n < 0) w.fail(new KernelError("EPIPE", "the program does not read its input"));
    else if (n < w.data.length) {
      moved ||= n > 0;
      w.data = w.data.subarray(n);
      break;
    } else w.done();
    moved = true;
    p.writes.shift();
  }
  if (p.closing && !p.writes.length) {
    p.closing = false;
    wasm.wos_close_input(pid);
    moved = true;
  }
  // Nobody reads or writes any more.
  if (p.ended && p.closed.every(Boolean)) {
    for (const w of p.writes) w.fail(new KernelError("EPIPE", "the program ended"));
    wasm.wos_release(pid);
    programs.delete(pid);
  }
  if (moved) wake();
}

function finish() {
  for (let pid; (pid = wasm.wos_ended()); ) {
    const bytes = output(4);
    const status = new DataView(bytes.buffer).getUint32(0, true);
    const p = programs.get(pid);
    if (!p) continue;
    clearTimeout(p.timer);
    p.ended = true;
    const signal = status & 0x7f;
    const why = signal ? text(256, 4) : "";
    const memoryGone = why.includes("out of memory");
    const reason = p.timedOut ? "timeout" : memoryGone ? "memory" : signal ? "signal" : "exit";
    postMessage({ event: "exited", pid, exit: { code: signal ? 128 + signal : status >> 8, signal: signal || null, reason } });
    wake();
  }
}

// ---- requests ----

const program = (pid) => {
  const p = programs.get(pid);
  if (!p) throw new KernelError("ESRCH", "the program ended");
  return p;
};
const file = (op, mode, ...paths) => {
  input(fields(...paths));
  const n = check(wasm.wos_file(op, mode), paths.join(" → "));
  wake();
  return n;
};
const json = (n) => JSON.parse(decoder.decode(output(n)));

const requests = {
  async boot({ module, memory: mib, processes, persist, images: urls, trace }) {
    const host = {
      realtime: () => Date.now(),
      monotonic: () => performance.now(),
      random: (at, length) => {
        const view = memory(at, length);
        for (let i = 0; i < length; i += 65536) crypto.getRandomValues(view.subarray(i, i + 65536));
      },
      log: (at, length) => postMessage({ event: "log", line: decoder.decode(memory(at, length).slice()) }),
    };
    const loadingImages = Promise.all(urls.map((url) => Image.open(url)));
    wasm = (await WebAssembly.instantiate(module, { host })).exports;
    wasm.wos_boot(mib, processes, Boolean(persist), trace);
    images = await loadingImages;
    const apply = (layer, what) => {
      input(layer);
      check(wasm.wos_apply_layer(), what);
    };
    for (const i of images) apply(i.layer, i.url.href);
    wasm.wos_set_base();
    if (persist) {
      store = await Store.open(persist, hash);
      if (store.root) apply(store.root, "saved files");
      savedGeneration = store.root ? wasm.wos_generation() : -1;
    }
  },

  async spawn({ argv, env, cwd, columns = 0, rows = 0, timeout }) {
    const command = fields(argv, env, cwd);
    const pid = check(
      await whenLoaded(() => {
        input(command);
        return wasm.wos_spawn(columns, rows);
      }),
      argv[0],
    );
    const p = { reads: [null, null], closed: [false, columns > 0], writes: [], closing: false, ended: false };
    if (timeout > 0) {
      p.timer = setTimeout(() => {
        p.timedOut = true;
        wasm.wos_signal(pid, 9);
        wake();
      }, timeout);
    }
    programs.set(pid, p);
    wake();
    return pid;
  },

  read({ pid, stream }) {
    const p = programs.get(pid);
    if (!p || p.closed[stream]) return null;
    return new Promise((answer) => {
      p.reads[stream] = answer;
      wake();
    });
  },
  closeOutput({ pid, stream }) {
    const p = programs.get(pid);
    if (!p) return;
    p.reads[stream]?.(null);
    p.reads[stream] = null;
    p.closed[stream] = true;
    wasm.wos_close_output(pid, stream);
    wake();
  },
  write({ pid, data }) {
    const p = program(pid);
    return new Promise((done, fail) => {
      p.writes.push({ data, done, fail });
      wake();
    });
  },
  closeInput({ pid }) {
    const p = programs.get(pid);
    if (p) p.closing = true;
    wake();
  },
  resize({ pid, columns, rows }) {
    wasm.wos_resize(pid, columns, rows);
    wake();
  },
  signal({ pid, signal }) {
    const there = wasm.wos_signal(pid, signal);
    wake();
    return Boolean(there);
  },

  async readFile({ path }) {
    const n = await whenLoaded(() => {
      input(fields(path));
      return wasm.wos_read_file();
    });
    return output(check(n, path));
  },
  writeFile({ path, data, mode }) {
    input(fields(path, data));
    check(wasm.wos_write_file(mode), path);
    wake();
  },
  stat: ({ path }) => json(file(0, 0, path)),
  lstat: ({ path }) => json(file(0, 1, path)),
  list: ({ path }) => json(file(1, 0, path)),
  mkdir: ({ path }) => void file(2, 0, path),
  remove: ({ path }) => void file(3, 0, path),
  rename: ({ path, to }) => void file(4, 0, path, to),
  symlink: ({ path, target }) => void file(5, 0, path, target),
  chmod: ({ path, mode }) => void file(6, mode, path),
  readlink: ({ path }) => decoder.decode(output(file(7, 0, path))),

  save: () => save(),
  usage: () => ({ memory: wasm.wos_memory(), programs: programs.size, loading: inFlight.size }),
  shutdown() {
    // Save first, but stop even if that fails.
    try {
      save();
    } finally {
      store?.close();
      store = null;
      setTimeout(close);
    }
  },
};

onmessage = async ({ data: { id, op, ...args } }) => {
  try {
    postMessage({ id, result: await requests[op](args) });
  } catch (e) {
    if (e instanceof WebAssembly.RuntimeError) throw e; // the kernel is broken: stop
    postMessage({ id, error: { message: e.message, code: e.code } });
  }
};
// An error in a promise must not go unnoticed: tell the page.
addEventListener("unhandledrejection", (e) => {
  throw e.reason;
});
