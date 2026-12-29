// Saved files, in the browser's private file system (OPFS).
//
// Everything is in one append-only file: file contents ("chunks", named by their
// SHA-256) and roots. A root is the file tree at one moment, as a kernel layer that
// names its chunks. The last complete root counts, so a crash or a closed tab in
// the middle of saving leaves the previous state, never a mixture.
//
// When most of the file is out of date, what is still used is copied to a second
// file, which then takes over. The higher generation number wins.
//
// The browser allows one open handle per file, so two tabs cannot use the same
// saved system at the same time.

const MAGIC = 0x31534f57; // "WOS1"
const HEADER = 16; // magic, zero, generation (f64)
const RECORD = 40; // type, length, hash
const CHUNK = 1;
const ROOT = 2;
const COMPACT_ABOVE = 32 << 20;

export const hex = (b) => Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("");

const failure = (code, message) => Object.assign(new Error(message), { code });

/** The folder that holds a saved system. */
async function folder(name) {
  if (!/^[\w.-]{1,100}$/.test(name) || /^\.+$/.test(name)) {
    throw failure("EINVAL", "persist: use letters, digits, '.', '_' and '-' only");
  }
  if (!navigator.storage?.getDirectory) throw failure("ENOTSUP", "this browser cannot save files here (no OPFS)");
  const root = await navigator.storage.getDirectory();
  return root.getDirectoryHandle("workeros", { create: true });
}

/** Delete a saved system. It must not be in use. */
export async function deleteSaved(name) {
  try {
    await (await folder(name)).removeEntry(name, { recursive: true });
  } catch (e) {
    if (e.name === "NoModificationAllowedError") throw failure("EBUSY", `the saved system "${name}" is in use`);
    if (e.name !== "NotFoundError") throw e;
  }
}

export class Store {
  /** `hash` computes a SHA-256 synchronously. */
  static async open(name, hash) {
    const dir = await (await folder(name)).getDirectoryHandle(name, { create: true });
    const files = [];
    try {
      for (const file of ["a", "b"]) {
        const handle = await dir.getFileHandle(file, { create: true });
        files.push(await handle.createSyncAccessHandle());
      }
    } catch (e) {
      for (const f of files) f.close();
      if (e.name === "NoModificationAllowedError" || e.name === "InvalidStateError") {
        throw failure("EBUSY", `the saved system "${name}" is already in use, perhaps in another tab`);
      }
      throw e;
    }
    return new Store(files, hash);
  }

  constructor(files, hash) {
    this.files = files;
    this.hash = hash;
    const best = files.map((f, i) => ({ i, ...this.#scan(f) })).sort((a, b) => b.generation - a.generation)[0];
    this.current = best.i;
    this.generation = best.generation;
    this.chunks = best.chunks;
    this.root = best.root;
    this.end = best.end;
    if (best.generation === 0) this.#start(1);
    // Cut off what an interrupted save left behind.
    else this.file.truncate(this.end);
  }

  get file() {
    return this.files[this.current];
  }

  /** Read what a file holds, up to its last complete root. */
  #scan(file) {
    const empty = { generation: 0, chunks: new Map(), root: null, end: HEADER };
    const size = file.getSize();
    const head = new DataView(new ArrayBuffer(HEADER));
    if (size < HEADER || file.read(head, { at: 0 }) < HEADER || head.getUint32(0, true) !== MAGIC) return empty;
    const found = { ...empty, generation: head.getFloat64(8, true) };
    const later = new Map();
    const record = new Uint8Array(RECORD);
    const view = new DataView(record.buffer);
    for (let at = HEADER; at + RECORD <= size; ) {
      file.read(record, { at });
      const [type, length] = [view.getUint32(0, true), view.getUint32(4, true)];
      const data = at + RECORD;
      if ((type !== CHUNK && type !== ROOT) || data + length > size) break;
      const name = hex(record.subarray(8));
      if (type === CHUNK) later.set(name, { at: data, length });
      else {
        const root = new Uint8Array(length);
        file.read(root, { at: data });
        if (hex(this.hash(root)) !== name) break;
        found.root = root;
        for (const [k, v] of later) found.chunks.set(k, v);
        later.clear();
        found.end = data + length;
      }
      at = data + length;
    }
    return found;
  }

  #start(generation) {
    const head = new DataView(new ArrayBuffer(HEADER));
    head.setUint32(0, MAGIC, true);
    head.setFloat64(8, generation, true);
    this.file.truncate(0);
    this.#write(head, 0);
    this.generation = generation;
    this.chunks = new Map();
    this.end = HEADER;
  }

  #write(data, at) {
    if (this.file.write(data, { at }) !== data.byteLength) throw new Error("the browser's storage is full");
  }

  #append(type, name, data) {
    const record = new Uint8Array(RECORD);
    const view = new DataView(record.buffer);
    view.setUint32(0, type, true);
    view.setUint32(4, data.length, true);
    record.set(name, 8);
    this.#write(record, this.end);
    this.#write(data, this.end + RECORD);
    const at = this.end + RECORD;
    this.end = at + data.length;
    return { at, length: data.length };
  }

  has(name) {
    return this.chunks.has(name);
  }

  read(name) {
    const c = this.chunks.get(name);
    if (!c) return null;
    const data = new Uint8Array(c.length);
    return this.file.read(data, { at: c.at }) === c.length ? data : null;
  }

  /**
   * Save a tree. `used` lists the chunks it needs from here, `get` gives the
   * contents of those that are not stored yet.
   */
  save(root, used, get) {
    const before = this.end;
    const added = [];
    try {
      for (const hash of used) {
        const name = hex(hash);
        if (this.chunks.has(name)) continue;
        this.chunks.set(name, this.#append(CHUNK, hash, get(hash)));
        added.push(name);
      }
      // The contents must be on disk before the root that relies on them.
      if (added.length) this.file.flush();
      this.#append(ROOT, this.hash(root), root);
      this.file.flush();
    } catch (e) {
      for (const name of added) this.chunks.delete(name);
      this.end = before;
      throw e;
    }
    this.root = root;
    if (this.end > COMPACT_ABOVE) {
      const needed = used.reduce((n, h) => n + RECORD + this.chunks.get(hex(h)).length, root.length);
      if (needed < this.end / 2) this.#compact(root, used);
    }
  }

  #compact(root, used) {
    const old = { current: this.current, generation: this.generation, chunks: this.chunks, end: this.end };
    const from = this.file;
    this.current ^= 1;
    try {
      this.#start(old.generation + 1);
      for (const hash of used) {
        const { at, length } = old.chunks.get(hex(hash));
        const data = new Uint8Array(length);
        if (from.read(data, { at }) !== length) throw new Error("cannot read saved files");
        this.chunks.set(hex(hash), this.#append(CHUNK, hash, data));
      }
      this.file.flush();
      this.#append(ROOT, this.hash(root), root);
      this.file.flush();
      from.truncate(0);
      from.flush();
    } catch {
      // Not enough room, for example. The old file is still complete.
      this.file.truncate(0);
      Object.assign(this, old);
    }
  }

  close() {
    for (const f of this.files) f.close();
  }
}
