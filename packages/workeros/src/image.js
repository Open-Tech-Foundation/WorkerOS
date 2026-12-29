// Read-only images, loaded in pieces when programs use them.
//
// `workeros image DIR OUT` makes two files. `index.bin` is loaded at boot: "WOI1",
// then three fields (a 32-bit length, then data): the data file's name, the file
// tree as a kernel layer, and a table of chunks (hash, 32-bit length) in the order
// they are in the data file. The data file's name changes with its contents, so it
// can be cached forever.

import { hex } from "./store.js";

/**
 * How much a request asks for. It starts small, because programs jump around in
 * their code, and doubles while reading goes on where the last request ended.
 */
const READ_AHEAD = [128 << 10, 2 << 20];
/** Chunks this close together are loaded in one request. */
const GAP = 128 << 10;

export class Image {
  static async open(url) {
    const base = new URL(url.endsWith("/") ? url : `${url}/`);
    const index = new Uint8Array(await fetchBytes(new URL("index.bin", base), { cache: "no-cache" }));
    const view = new DataView(index.buffer);
    if (index.length < 4 || view.getUint32(0, true) !== 0x31494f57) throw new Error(`${base}: not a WorkerOS image`);
    let at = 4;
    const field = () => {
      const length = view.getUint32(at, true);
      at += 4 + length;
      if (at > index.length) throw new Error(`${base}: damaged image`);
      return index.subarray(at - length, at);
    };
    return new Image(base, new TextDecoder().decode(field()), field(), field());
  }

  constructor(base, name, layer, table) {
    this.url = new URL(name, base);
    this.layer = layer;
    this.whole = null;
    this.list = [];
    this.where = new Map();
    /** Where recent requests ended: chunk number → size of the next one. */
    this.ends = new Map();
    const view = new DataView(table.buffer, table.byteOffset, table.length);
    let offset = 0;
    for (let i = 0; i + 36 <= table.length; i += 36) {
      const length = view.getUint32(i + 32, true);
      this.where.set(hex(table.subarray(i, i + 32)), this.list.length);
      this.list.push({ offset, length });
      offset += length;
    }
  }

  has(name) {
    return this.where.has(name);
  }

  /** Load chunks, calling `got(bytes)` for each, including some extra ones. */
  async load(names, got) {
    const wanted = names.map((n) => this.where.get(n)).sort((a, b) => a - b);
    const ranges = [];
    for (const i of wanted) {
      const { offset, length } = this.list[i];
      const last = ranges.at(-1);
      if (last && offset <= last.end + GAP) last.to = Math.max(last.to, i);
      else ranges.push({ from: i, to: i, end: 0 });
      ranges.at(-1).end = offset + length;
    }
    await Promise.all(
      ranges.map(async (r) => {
        const start = this.list[r.from].offset;
        const ahead = Math.min(this.ends.get(r.from) ?? READ_AHEAD[0], READ_AHEAD[1]);
        this.ends.delete(r.from);
        while (r.to + 1 < this.list.length && this.list[r.to + 1].offset - start < ahead) r.to++;
        this.ends.set(r.to + 1, ahead * 2);
        if (this.ends.size > 64) this.ends.delete(this.ends.keys().next().value);
        const end = this.list[r.to].offset + this.list[r.to].length;
        const data = await this.#range(start, end);
        for (let i = r.from; i <= r.to; i++) {
          const { offset, length } = this.list[i];
          got(data.subarray(offset - start, offset - start + length));
        }
      }),
    );
  }

  async #range(start, end) {
    if (!this.whole) {
      const r = await fetch(this.url, { headers: { Range: `bytes=${start}-${end - 1}` } });
      if (r.status === 206) return new Uint8Array(await r.arrayBuffer());
      if (!r.ok) throw new Error(`${this.url}: ${r.status}`);
      // This server does not support ranges and sent everything.
      this.whole = new Uint8Array(await r.arrayBuffer());
    }
    return this.whole.subarray(start, end);
  }
}

async function fetchBytes(url, options) {
  const r = await fetch(url, options);
  if (!r.ok) throw new Error(`${url}: ${r.status} ${r.statusText}`);
  return r.arrayBuffer();
}
