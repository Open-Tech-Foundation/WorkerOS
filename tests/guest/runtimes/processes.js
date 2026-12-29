// Child processes, messages, signals and worker threads.
if (process.argv[2] === "child") {
  process.on("message", (n) => process.send({ twice: n * 2 }));
  process.on("disconnect", () => process.exit(5));
  return;
}
const cp = require("child_process"), { once } = require("events"), { Worker } = require("worker_threads");
(async () => {
  console.log(cp.execSync("echo from sh; echo two | cat").toString());
  console.log(cp.spawnSync("cat", { input: "z".repeat(300000) }).stdout.length);
  try { cp.execFileSync("false"); } catch (e) { console.log("status", e.status); }
  console.log(cp.spawnSync("no-such-program").error.code);
  const child = cp.fork(__filename, ["child"], { execArgv: process.execArgv });
  child.send(21);
  console.log(await once(child, "message").then((m) => m[0]));
  child.disconnect();
  console.log("exit", ...(await once(child, "exit")));
  const sleep = cp.spawn("sleep", ["20"]);
  setTimeout(() => sleep.kill(), 30);
  console.log("exit", ...(await once(sleep, "exit")));
  process.once("SIGUSR2", () => console.log("signal"));
  process.kill(process.pid, "SIGUSR2");
  const shared = new SharedArrayBuffer(4);
  const count = `const a = new Int32Array(require("worker_threads").workerData);
    for (let i = 0; i < 5000; i++) Atomics.add(a, 0, 1)`;
  const workers = [1, 2, 3].map(() => new Worker(count, { eval: true, workerData: shared }));
  await Promise.all(workers.map((w) => once(w, "exit")));
  console.log("atomics", new Int32Array(shared)[0]);
})();
