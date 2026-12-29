# @opentf/workeros

The JavaScript SDK for WorkerOS: run real ARM64 programs in a browser tab. Not
published yet. All options and methods are in [`src/index.d.ts`](src/index.d.ts).

```js
import { boot } from "@opentf/workeros";

const os = await boot({ add: ["node"], memory: "1GiB", persist: "my-project" });

await os.fs.mkdir("/work");
await os.fs.write("/work/hi.sh", "echo hello $1");
const { stdout, code } = await os.exec("sh", ["hi.sh", "you"], { cwd: "/work", timeout: 10_000 });

const p = await os.spawn("sh", ["-c", "sleep 1; echo done"]);
p.stderr.cancel();
for await (const bytes of p.stdout) show(bytes);
const { reason } = await p.exited; // "exit", "signal", "timeout", "memory" or "shutdown"

const term = await os.terminal({ cols: 100, rows: 30 });
await term.write("ls\r");

await os.shutdown();
```

## Good to know

- **Build:** `tsr wasm` makes `workeros.wasm` and `tsr base` the built-in programs in
  `base/`: a shell (dash), coreutils and grep. No special headers are needed.
- **Add-ons:** `tsr add-ons` makes `bash`, `node` and `python` in `target/add-ons`. Put
  them on any static server and set `addOns` to that folder's URL, with CORS if it is
  another site. `workeros image DIR OUT` makes one from your own folder: add its URL.
- **Downloads:** only the parts that programs use, once. They stay in the browser's
  cache; `caches.delete("workeros-images")` removes them.
- **Saving:** with `persist`, files are saved within about a second, and at once by
  `os.save()`, `fsync` and `os.shutdown()`. `/tmp` is not saved. One tab at a time
  can use a name. The browser may clear its storage unless your app asks for
  `navigator.storage.persist()`.
- **Output:** a program waits while nobody reads its output, so read or cancel both
  `stdout` and `stderr`.
- **Not there yet:** networking, previews (`src/preview*.js` is kept for that) and
  snapshots. See `SPEC.md` §13.
