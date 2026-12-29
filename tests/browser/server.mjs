// A static file server for tests and the demo: node server.mjs PORT [/url=]DIR...
import { createReadStream } from "node:fs";
import { stat } from "node:fs/promises";
import { createServer } from "node:http";
import { extname, join, normalize } from "node:path";

const TYPES = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".mjs": "text/javascript", ".css": "text/css", ".wasm": "application/wasm" };

/** `first(req, res)` may answer a request itself, and then returns true. */
export function serve(port, folders, log = () => {}, first = () => false) {
  const server = createServer(async (req, res) => {
    if (first(req, res)) return;
    try {
      const url = new URL(req.url, "http://localhost");
      let path = normalize(decodeURIComponent(url.pathname));
      if (path.endsWith("/")) path += "index.html";
      else if (!extname(path)) path += "/index.html"; // as static hosts do
      const [prefix, dir] = folders.find(([p]) => path.startsWith(p)) ?? [];
      if (!dir) throw 0;
      const file = join(dir, path.slice(prefix.length));
      const { size } = await stat(file);
      const headers = { "content-type": TYPES[extname(file)] ?? "application/octet-stream", "cache-control": "no-cache" };
      const range = /^bytes=(\d+)-(\d*)$/.exec(req.headers.range ?? "");
      const start = range ? Number(range[1]) : 0;
      const end = Math.min(range && range[2] ? Number(range[2]) : size - 1, size - 1);
      if (range) headers["content-range"] = `bytes ${start}-${end}/${size}`;
      headers["content-length"] = size ? end - start + 1 : 0;
      log(path, headers["content-length"]);
      res.writeHead(range ? 206 : 200, headers);
      if (size) createReadStream(file, { start, end }).pipe(res);
      else res.end();
    } catch {
      res.writeHead(404).end("not found");
    }
  });
  return new Promise((ready) => server.listen(port, "127.0.0.1", () => ready(server)));
}

if (process.argv[1] === import.meta.filename) {
  const [port, ...args] = process.argv.slice(2);
  // The longest prefix first, so that "/" comes last.
  const folders = args.map((a) => (a.includes("=") ? a.split("=") : ["/", a])).sort((a, b) => b[0].length - a[0].length);
  await serve(Number(port), folders);
  console.log(`http://localhost:${port}/`);
}
