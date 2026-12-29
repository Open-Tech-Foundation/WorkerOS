// Read-only images, loaded in pieces when programs use them.
//
// `workeros image DIR OUT` makes `index.bin`, which is loaded at boot, and pieces.
// `index.bin` is "WOI2", then, compressed, three fields (a 32-bit length, then
// data): the file tree as a kernel layer, a table of chunks (hash, 32-bit length),
// and a table of pieces (16 bytes that name it, 32-bit number of chunks). Pieces
// hold the chunks in the order of the table, compressed with gzip.
//
// Pieces are named by their contents and kept in the browser's cache, so each is
// loaded once, and programs that ran before also start without a network.

import { hex } from "./store.js";

const MAGIC = 0x32494f57;
const CACHE = "workeros-images";
/** Load at most this many pieces ahead while a file is read in order. */
const AHEAD = 8;
/** Wait this long before trying again, in milliseconds. */
const RETRIES = [300, 1500];

export class Image {
  static async open(url) {
    const base = new URL(url.endsWith("/") ? url : `${url}/`);
    // Private windows and pages without HTTPS may have no cache.
    const cache = await globalThis.caches?.open(CACHE).catch(() => undefined);
    const at = new URL("index.bin", base).href;
    let index;
    try {
      index = await load(at, { cache: "no-cache" });
    } catch (e) {
      const kept = e.status ? undefined : await cache?.match(at);
      if (!kept) throw e;
      return Image.#read(base, new Uint8Array(await kept.arrayBuffer()), cache);
    }
    const image = await Image.#read(base, index, cache);
    image.#keep(at, index).catch(() => {}); // it works without
    return image;
  }

  static async #read(base, index, cache) {
    if (index.length < 4 || new DataView(index.buffer).getUint32(0, true) !== MAGIC) {
      throw new Error(`${base}: not an image for this version of WorkerOS`);
    }
    const data = await unpack(index.subarray(4)).catch(() => new Uint8Array(0));
    const view = new DataView(data.buffer);
    let at = 0;
    const field = () => {
      const length = at + 4 <= data.length ? view.getUint32(at, true) : Infinity;
      at += 4 + length;
      if (at > data.length) throw new Error(`${base}: damaged image`);
      return data.subarray(at - length, at);
    };
    return new Image(base, field(), field(), field(), cache);
  }

  constructor(base, layer, table, pieces, cache) {
    this.url = base;
    this.layer = layer;
    this.cache = cache;
    /** Chunk name → number of the piece it is in. */
    this.where = new Map();
    /** { url, lengths: of its chunks } */
    this.pieces = [];
    /** Pieces being loaded: number → promise of their chunks. */
    this.loading = new Map();
    /** Where reading in order would go on: piece number → how many to load ahead. */
    this.next = new Map();
    const sizes = new DataView(table.buffer, table.byteOffset, table.length);
    const counts = new DataView(pieces.buffer, pieces.byteOffset, pieces.length);
    let chunk = 0;
    for (let i = 0; i + 20 <= pieces.length; i += 20) {
      const lengths = [];
      for (let n = counts.getUint32(i + 16, true); n > 0; n--, chunk += 36) {
        this.where.set(hex(table.subarray(chunk, chunk + 32)), this.pieces.length);
        lengths.push(sizes.getUint32(chunk + 32, true));
      }
      this.pieces.push({ url: new URL(`${hex(pieces.subarray(i, i + 16))}.bin`, base).href, lengths });
    }
  }

  has(name) {
    return this.where.has(name);
  }

  /** Load chunks, calling `got(bytes)` for each, including some extra ones. */
  async load(names, got) {
    const wanted = new Set(names.map((n) => this.where.get(n)));
    const ahead = new Set();
    for (const i of wanted) {
      const n = this.next.get(i) ?? 0;
      this.next.delete(i);
      for (let k = i + 1; k <= i + n && k < this.pieces.length; k++) if (!wanted.has(k)) ahead.add(k);
      this.next.set(i + n + 1, Math.min(n * 2 || 1, AHEAD));
      if (this.next.size > 64) this.next.delete(this.next.keys().next().value);
    }
    const give = async (i) => (await this.#piece(i)).forEach(got);
    // Nobody waits for these yet. If they fail, they are loaded again when needed.
    for (const i of ahead) give(i).catch(() => {});
    await Promise.all([...wanted].map(give));
  }

  #piece(i) {
    let p = this.loading.get(i);
    if (!p) {
      p = this.#fetch(this.pieces[i]).finally(() => this.loading.delete(i));
      this.loading.set(i, p);
    }
    return p;
  }

  async #fetch({ url, lengths }) {
    const split = async (packed) => {
      const data = await unpack(packed);
      let at = 0;
      const chunks = lengths.map((n) => data.subarray(at, (at += n)));
      if (at !== data.length) throw new Error(`${url}: damaged`);
      return chunks;
    };
    const kept = await this.cache?.match(url).catch(() => undefined);
    if (kept) {
      try {
        return await split(new Uint8Array(await kept.arrayBuffer()));
      } catch {
        // Damaged in the cache: load it again.
      }
    }
    const packed = await load(url);
    const chunks = await split(packed);
    // When there is no room, it is loaded again next time.
    this.cache?.put(url, new Response(packed)).catch(() => {});
    return chunks;
  }

  /** Keep the index for use without a network, and drop pieces of older versions. */
  async #keep(at, index) {
    if (!this.cache) return;
    const old = await this.cache.match(at);
    if (old) {
      const before = new Uint8Array(await old.arrayBuffer());
      if (before.length === index.length && before.every((b, i) => b === index[i])) return;
      const used = new Set(this.pieces.map((p) => p.url));
      for (const { url } of await this.cache.keys()) {
        if (new URL(".", url).href === this.url.href && !used.has(url)) await this.cache.delete(url);
      }
    }
    await this.cache.put(at, new Response(index));
  }
}

async function unpack(data) {
  const stream = new Response(data).body.pipeThrough(new DecompressionStream("gzip"));
  return new Uint8Array(await new Response(stream).arrayBuffer());
}

/** Fetch a file, trying again after network and server problems. */
async function load(url, options) {
  for (let i = 0; ; i++) {
    let error;
    try {
      const r = await fetch(url, options);
      if (r.ok) return new Uint8Array(await r.arrayBuffer());
      error = Object.assign(new Error(`${url}: ${r.status} ${r.statusText}`), { status: r.status });
    } catch (e) {
      error = new Error(`${url}: ${e.message}`);
    }
    const temporary = !error.status || error.status === 429 || error.status >= 500;
    if (!temporary || i === RETRIES.length) throw error;
    await new Promise((r) => setTimeout(r, RETRIES[i]));
  }
}
