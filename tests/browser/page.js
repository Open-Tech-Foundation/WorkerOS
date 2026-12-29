// Tests that run in a page. run.mjs calls `tests.NAME()` in each browser.
import { boot, deleteSaved } from "/sdk/src/index.js";

const equal = (got, want, what) => {
  const [a, b] = [got, want].map((v) => JSON.stringify(v));
  if (a !== b) throw new Error(`${what}: got ${a}, want ${b}`);
};
const rejects = async (promise, code, what) => {
  const e = await promise.then(() => null, (e) => e);
  if (!e || (e.code ?? e.message) !== code) throw new Error(`${what}: got ${e?.code ?? e}, want ${code}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const file = async (path) => (await fetch(path)).text();

/** Read a terminal until its output matches. */
function screen(term) {
  let text = "";
  let changed = () => {};
  (async () => {
    const decoder = new TextDecoder();
    for await (const d of term.output) {
      text += decoder.decode(d, { stream: true });
      changed();
    }
  })();
  return async (pattern, what = pattern) => {
    const deadline = performance.now() + 20_000;
    for (;;) {
      const m = pattern.exec(text);
      if (m) {
        text = text.slice(m.index + m[0].length);
        return m;
      }
      const left = deadline - performance.now();
      if (left < 0) throw new Error(`no ${what} on the terminal: ${JSON.stringify(text.slice(-500))}`);
      await Promise.race([new Promise((r) => (changed = r)), sleep(left)]);
    }
  };
}

/** Run a program and compare with the output recorded on Linux. */
async function compare(os, name, command, args, { cwd = "/tmp", input = "" } = {}) {
  const start = performance.now();
  const r = await os.exec(command, args, { cwd, input });
  const want = (await file(`/guest/${name}.want`)).split("\n");
  const got = `${r.stdout}exit ${r.code}`.split("\n");
  const at = got.findIndex((l, i) => l !== want[i]);
  if (at >= 0) throw new Error(`${name}, line ${at + 1}: got ${JSON.stringify(got[at])}, want ${JSON.stringify(want[at])}\n${r.stderr.slice(-500)}`);
  return `${name} ${Math.round(performance.now() - start)} ms`;
}

/** Playwright's WebKit for Linux has no `navigator.storage`. Safari does. */
const noStorage = () => !navigator.storage?.getDirectory && "skipped: this browser build cannot save files";

/** What the tests of the system itself need besides the built-in programs. */
const ADD = ["bash", "/image"];

globalThis.tests = {
  async "programs, compared with Linux"() {
    const os = await boot({ add: ADD });
    const input = await file("/guest/input.txt");
    // All at once: programs must not disturb each other. Each has its own folder.
    const programs = ["hello-musl", "hello-glibc", "std-rust", "proc-musl", "proc-glibc", "threads-musl", "threads-glibc", "go"];
    const times = await Promise.all([
      ...programs.map((p) => compare(os, p, `./${p}`, ["one", "two words"], { cwd: `/guest/${p}`, input })),
      compare(os, "sh-dash", "/bin/dash", ["../scripts/shell.sh", "A"]),
      compare(os, "bash-only", "/bin/bash", ["../scripts/bash.sh", "A"]),
    ]);
    // The same folder is used by both shells, so not at the same time.
    times.push(await compare(os, "sh-bash", "/bin/bash", ["../scripts/shell.sh", "A"]));
    equal((await os.usage()).memory, 0, "memory after all programs ended");
    await os.shutdown();
    return times.join(", ");
  },

  async "terminals and job control"() {
    const os = await boot({ add: ADD });
    const term = await os.terminal({ command: "/bin/bash", args: ["--norc", "-i"], cols: 90, rows: 20 });
    const see = screen(term);
    await see(/bash.*\$ /, "prompt");
    await term.write("echo first$((2 + 3))\r");
    await see(/\nfirst5\r\n/);
    await term.write("\x1b[A\r");
    await see(/\nfirst5\r\n/, "history");
    await term.write("sleep 60\r");
    await see(/sleep 60\r\n/);
    await sleep(300);
    await term.write("\x1a");
    await see(/Stopped .*sleep 60/);
    await term.write("fg\r");
    await see(/fg\r\nsleep 60/);
    await term.write("\x03");
    await see(/\$ /);
    await term.write('echo "int $?"\r');
    await see(/\nint 130\r\n/);
    await term.resize(61, 11);
    await term.write("echo $LINES-$COLUMNS; echo $LINES-$COLUMNS\r");
    await see(/11-61/, "new size");
    await term.write("exit 5\r");
    equal(await term.exited, { code: 5, signal: null, reason: "exit" }, "exit");

    // Typing before the shell is ready is not lost.
    const early = await os.terminal({ command: "/bin/bash", args: ["--norc", "-i"] });
    await early.write("echo ear");
    const seeEarly = screen(early);
    await seeEarly(/bash.*\$ /, "prompt");
    await sleep(100);
    await early.write("ly$((3 + 4))\r");
    await seeEarly(/\nearly7\r\n/);

    // Two terminals are separate sessions.
    const [a, b] = await Promise.all([os.terminal(), os.terminal()]);
    const [seeA, seeB] = [screen(a), screen(b)];
    await b.write("sleep 0.5; echo b$((1+1))\r");
    await a.write("\x03");
    await seeA(/\n\$ /, "prompt after Ctrl-C");
    await a.write("echo a$((1+1))\r");
    await seeA(/\na2\r\n/);
    await seeB(/\nb2\r\n/, "b, not interrupted by a");
    await os.shutdown();
    equal((await a.exited).reason, "shutdown", "shutdown");
    await rejects(os.fs.stat("/"), "this system was shut down", "after shutdown");
  },

  async "streams, limits and errors"() {
    const os = await boot({ add: ADD });
    equal(await os.exec("sh", ["-c", "cat; echo err >&2; exit 3"], { input: "héllo\n" }), { code: 3, signal: null, reason: "exit", stdout: "héllo\n", stderr: "err\n" }, "exec");
    equal((await os.exec("sh", ["-c", "echo $A$PWD"], { env: { A: "x=" }, cwd: "/bin" })).stdout, "x=/bin\n", "env and cwd");
    // Much more than any buffer holds, both ways.
    const big = "0123456789abcde\n".repeat(200_000);
    equal((await os.exec("cat", [], { input: big })).stdout === big, true, "3 MB through cat");
    // A program waits while nobody reads, and memory does not grow.
    const yes = await os.spawn("yes");
    const reader = yes.stdout.getReader();
    equal(new TextDecoder().decode((await reader.read()).value).slice(0, 4), "y\ny\n", "yes");
    await sleep(300);
    await reader.cancel();
    equal((await yes.exited).signal, 13, "SIGPIPE when nobody reads any more");
    // Input arrives while the program runs.
    const cat = await os.spawn("cat");
    const out = cat.stdout[Symbol.asyncIterator]();
    for (const word of ["one", "two"]) {
      await cat.write(word);
      equal(new TextDecoder().decode((await out.next()).value), word, "interactive input");
    }
    await cat.stdin.close();
    equal((await cat.exited).code, 0, "end of input");

    const t = performance.now();
    equal((await os.exec("sleep", ["60"], { timeout: 300 })).reason, "timeout", "timeout");
    const loop = await os.spawn("sh", ["-c", "while :; do :; done"]);
    await sleep(100);
    equal((await os.exec("echo", ["still works"])).stdout, "still works\n", "beside a busy program");
    equal(await loop.kill("SIGKILL"), true, "kill");
    equal(await loop.exited, { code: 137, signal: 9, reason: "signal" }, "killed");
    equal(await loop.kill(), false, "kill after the end");
    if (performance.now() - t > 20_000) throw new Error("too slow");

    await rejects(os.spawn("nope"), "ENOENT", "missing program");
    await rejects(os.spawn("sh", [], { cwd: "/nope" }), "ENOENT", "missing directory");
    await rejects(os.fs.read("/nope"), "ENOENT", "missing file");
    await rejects(os.fs.write("/bin", "x"), "EISDIR", "writing to a directory");
    await os.shutdown();

    // A program that uses too much memory ends; the system goes on.
    const small = await boot({ add: ADD, memory: "40MiB" });
    equal((await small.exec("dd", ["if=/dev/zero", "of=/dev/null", "bs=100M", "count=1"])).reason, "memory", "out of memory");
    equal((await small.exec("echo", ["ok"])).stdout, "ok\n", "after running out of memory");
    await small.shutdown();
  },

  async "files from the page"() {
    const os = await boot({ add: ADD });
    const { fs } = os;
    await fs.mkdir("/a/b/c");
    await fs.write("/a/b/run.sh", "#!/bin/sh\necho \"from $0\"\n", { mode: 0o755 });
    equal((await os.exec("/a/b/run.sh")).stdout, "from /a/b/run.sh\n", "run a written script");
    const data = new Uint8Array(300_000).map((_, i) => i * 7);
    await fs.write("/a/data", data);
    equal((await os.exec("sh", ["-c", "cat /a/data /a/data > /a/twice; wc -c < /a/twice"])).stdout.trim(), "600000", "wc");
    const twice = await fs.read("/a/twice");
    equal([twice.length, twice.every((v, i) => v === data[i % data.length])], [600_000, true], "read back");
    await fs.symlink("b", "/a/link");
    equal([(await fs.stat("/a/link")).type, (await fs.lstat("/a/link")).type, await fs.readlink("/a/link")], ["directory", "symlink", "b"], "links");
    equal((await fs.list("/a")).map((e) => `${e.name}:${e.type}`), ["b:directory", "data:file", "link:symlink", "twice:file"], "list");
    await fs.rename("/a/data", '/a/odd "näme"\n');
    equal((await fs.list("/a"))[3 - 1].name, 'odd "näme"\n', "odd names");
    await fs.remove("/a");
    await rejects(fs.stat("/a"), "ENOENT", "removed");
    await os.shutdown();
  },

  async "the built-in system, and missing add-ons"() {
    const os = await boot();
    equal((await os.exec("sh", ["-c", "ls /bin | grep -cx -e ls -e sh -e bash"])).stdout, "2\n", "a shell and tools, no bash");
    await os.shutdown();
    await rejects(boot({ add: ["nothing"] }), `${location.origin}/sdk/add-ons/nothing/index.bin: 404 Not Found`, "missing add-on");
    await rejects(boot({ add: ["/sdk/src/index.js"] }), `${location.origin}/sdk/src/index.js/index.bin: 404 Not Found`, "missing image");
  },

  async "add-ons over a bad connection, and without one"() {
    const says = async (url, what) => {
      const os = await boot({ add: [url] });
      equal((await os.exec("bash", ["-c", "echo ok"])).stdout, "ok\n", what);
      await os.shutdown();
    };
    await says("/flaky/bash", "every file failed once");
    const cache = await caches.open("workeros-images");
    // Playwright's WebKit for Linux accepts files and forgets them.
    await cache.put("/probe", new Response("x"));
    if (!(await cache.match("/probe"))) return "skipped the rest: this browser build keeps no cache";
    const kept = async (folder) => (await cache.keys()).filter((r) => new URL(r.url).pathname.startsWith(folder));
    // Pieces are written to the cache in the background.
    await says("/down/bash", "first use");
    await sleep(300);
    await fetch("/go-down");
    await says("/down/bash", "from the cache only");
    const pieces = (await kept("/flaky/bash/")).filter((r) => !r.url.endsWith("index.bin"));
    if (!pieces.length) throw new Error("nothing was kept");
    for (const r of pieces) await cache.put(r, new Response("damaged"));
    // A piece of an older version of the image.
    await cache.put("/flaky/bash/old.bin", new Response("old"));
    await cache.put("/flaky/bash/index.bin", new Response("old"));
    await says("/flaky/bash", "a damaged cache");
    await sleep(300);
    equal((await kept("/flaky/bash/old.bin")).length, 0, "pieces of the old version");
    return `${pieces.length} pieces used`;
  },

  /** Run before a reload, and `saved` after it. */
  async "saving, before a reload"() {
    if (noStorage()) return noStorage();
    await rejects(boot({ persist: "../x" }), "EINVAL", "bad name");
    const os = await boot({ add: ADD, persist: "test" });
    const script = `mkdir -p /work/d && cd /work && for i in 1 2 3 4 5; do echo "file $i" > d/$i; done
      ln d/1 hard; ln -s d/2 soft; seq 1 30000 > big; echo changed > /etc/motd; rm /etc/removed; chmod 700 d/3; echo x > /tmp/t`;
    await os.exec("sh", ["-c", script]);
    // `dd conv=fsync` returns only when the file is saved: the page may go away at once.
    const r = await os.exec("dd", ["of=/work/synced", "conv=fsync"], { input: "safe" });
    equal(r.code, 0, `dd: ${r.stderr}`);
    await rejects(boot({ add: ADD, persist: "test" }), "EBUSY", "second use");
    await rejects(deleteSaved("test"), "EBUSY", "deleting while in use");
    // Not saved explicitly, and no shutdown.
  },
  async "saving, after a reload"() {
    if (noStorage()) return noStorage();
    let os;
    // The browser may need a moment to release the file of the page before.
    for (let i = 0; !os; i++) {
      try {
        os = await boot({ add: ADD, persist: "test" });
      } catch (e) {
        if (i === 20 || !/in use/.test(e.message)) throw e;
        await sleep(100);
      }
    }
    const run = async (s) => (await os.exec("sh", ["-c", s])).stdout;
    const want = "safe\nfile 1\nfile 2\n30000\nchanged\ngone\nrwx------\n";
    const check = "cd /work; cat synced; echo; cat hard soft; wc -l < big; cat /etc/motd; test -e /etc/removed || echo gone; ls -l d/3 | cut -c2-10; test ! -e /tmp/t || echo tmp";
    equal(await run(check), want, "files after a reload");
    equal((await os.fs.stat("/work/hard")).size, 7, "hard link");
    // Many changes force the store to compact itself.
    for (let i = 0; i < 8; i++) {
      await os.fs.write("/work/churn", new Uint8Array(6 << 20).map((_, j) => (j >> 3) * (i + 3)));
      await os.save();
    }
    await os.fs.remove("/work/churn");
    await os.shutdown();
    os = await boot({ add: ADD, persist: "test" });
    equal(await run(check), want, "after compaction and a restart");
    const { usage } = await navigator.storage.estimate();
    await os.shutdown();
    await deleteSaved("test");
    await deleteSaved("test"); // nothing there is not an error
    os = await boot({ add: ADD, persist: "test" });
    await rejects(os.fs.stat("/work"), "ENOENT", "after deleting");
    await os.shutdown();
    return `${Math.round((usage ?? 0) / 1024)} KiB stored`;
  },

  async "speed"() {
    const t0 = performance.now();
    const os = await boot({ add: ADD });
    const t1 = performance.now();
    await os.exec("dash", ["-c", "echo"]);
    const t2 = performance.now();
    const r = await os.exec("/guest/bench/bench");
    const t3 = performance.now();
    equal(r.code, 0, "bench");
    await os.shutdown();
    return `boot ${Math.round(t1 - t0)} ms, first shell ${Math.round(t2 - t1)} ms, 157 million instructions in ${Math.round(t3 - t2)} ms (${Math.round(157e3 / (t3 - t2))} million/s)`;
  },
};

/** Tests of `/?runtimes`: the official builds of Node and Python. */
const runtimes = {
  // These come first, while nothing is in the browser's cache.
  async "first start of node"() {
    return firstStart("node", "node", ["-e", "1"]);
  },
  async "first start of python"() {
    return firstStart("python", "python3", ["-c", "1"]);
  },
  async "node and python, compared with Linux"() {
    const input = await file("/guest/input.txt");
    const run = async (name, program, ...args) => {
      // Each in a worker of its own, to use several cores.
      const os = await boot({ add: ["node", "python", "/image"] });
      const time = await compare(os, name, program, args, { cwd: "/t", input });
      await os.shutdown();
      return time;
    };
    const times = await Promise.all([
      ...["files.js", "processes.js", "engine.js", "modules.mjs"].map((t) => run(t, "node", t)),
      run("files.js-jitless", "node", "--jitless", "files.js"),
      run("all.py", "python3", "all.py"),
    ]);
    return times.join(", ");
  },
};
/** Start a program for the first time, again, and in a new system. */
async function firstStart(addOn, program, args) {
  const times = [];
  for (const again of [true, false]) {
    let start = performance.now();
    const os = await boot({ add: [addOn] });
    for (let i = 0; i < (again ? 2 : 1); i++) {
      equal((await os.exec(program, args)).code, 0, program);
      times.push(Math.round(performance.now() - start));
      start = performance.now();
    }
    await os.shutdown();
  }
  return `${times[0]} ms, then ${times[1]} ms, new system ${times[2]} ms`;
}
if (location.search === "?runtimes") globalThis.tests = runtimes;
globalThis.ready = true;
