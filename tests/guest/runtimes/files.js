// Files, streams, watching and compression.
const fs = require("fs"), path = require("path"), zlib = require("zlib"), crypto = require("crypto");
const { pipeline } = require("stream/promises");
(async () => {
  const d = fs.mkdtempSync("/tmp/node-"), f = path.join(d, "a.txt");
  const seen = new Set();
  const watcher = fs.watch(d, (type, name) => seen.add(`${type} ${name}`));
  fs.writeFileSync(f, "x".repeat(100000));
  fs.copyFileSync(f, `${f}2`);
  fs.cpSync(d, `${d}c`, { recursive: true });
  await fs.promises.appendFile(f, "end");
  console.log(fs.statSync(f).size, fs.readdirSync(`${d}c`));
  await pipeline(fs.createReadStream(f), zlib.createGzip(), fs.createWriteStream(`${f}.gz`));
  console.log(zlib.gunzipSync(fs.readFileSync(`${f}.gz`)).length);
  fs.renameSync(`${f}2`, `${f}3`);
  fs.symlinkSync("a.txt", `${d}/link`);
  console.log(fs.readlinkSync(`${d}/link`), path.basename(fs.realpathSync(`${d}/link`)));
  await new Promise((r) => setTimeout(r, 200));
  watcher.close();
  for (const e of ["rename a.txt", "change a.txt", "rename a.txt3", "rename link"]) console.log(e, seen.has(e));
  const h = await fs.promises.open(f, "r+");
  await h.writev([Buffer.from("one"), Buffer.from("two")], 10);
  console.log((await h.read(Buffer.alloc(8), 0, 8, 9)).buffer.toString());
  await h.truncate(12);
  await h.sync();
  await h.close();
  console.log(fs.readFileSync(f, "utf8"));
  for (const bad of ["/none", "/none/x"]) try { fs.readFileSync(bad); } catch (e) { console.log(e.code); }
  try { fs.rmdirSync(d); } catch (e) { console.log(e.code); }
  fs.rmSync(d, { recursive: true });
  fs.rmSync(`${d}c`, { recursive: true });
  console.log(fs.existsSync(d), crypto.createHash("sha256").update("abc").digest("hex"));
  console.log(crypto.pbkdf2Sync("a", "b", 1000, 8, "sha256").toString("hex"), crypto.randomBytes(8).length);
})();
