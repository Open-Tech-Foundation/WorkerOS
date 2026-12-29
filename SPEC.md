# WorkerOS Specification

Status: **draft for review** · 2026-12-28

This replaces the direction set in `ARCHITECTURE.md`, `DECISIONS.md`, `PLAN.md`
and `NODE_COMPAT.md`. Those files were removed in milestone M0 (§13) and remain in Git under the
tag `v0-js-runtime`.

## 1. What we are building

> A minimal, headless, Unix-like OS that runs in browser workers and executes
> real, unmodified ARM64 programs: Node, Python, Go, Rust, Git and shells.

A web app embeds it as a library. The app owns all UI. The OS provides
processes, files, terminals and ports.

```
web app (any framework)
   │  SDK: files · spawn · terminals · ports · snapshots
   ▼
WorkerOS  ── kernel + ARM64 emulator, one wasm module, shared memory
   ▼
browser workers
```

### Use cases, in priority order

1. Sandboxes for AI agents and AI-written code.
2. Quick testing and playgrounds for Node, Python, Go and Rust.
3. Interactive docs and courses.
4. Terminal coding agents running in a tab.

### Priorities, in order

1. **Reliable:** programs behave correctly, or fail with a clear error.
2. **Compatible:** upstream binaries run without source changes.
3. **Small:** little to download, low idle memory.
4. **Fast:** good enough to feel smooth. Never at the cost of 1 or 2.

### Non-goals

- GUI, compositor, window manager, audio, GPU.
- Being Linux: no drivers, kernel modules, namespaces, cgroups or systemd.
- x86 programs.
- Production servers, or work that must outlive the tab.
- Matching native speed.

## 2. Key decisions

| # | Decision | Why |
|---|---|---|
| D1 | Emulate **AArch64 user-mode code** | V8's JIT, Go, Rust and C compilers already target it. CPU code is not tied to any OS |
| D2 | **Our own kernel**, in Rust | Small, permissive licence, designed for workers |
| D3 | Accept a **documented subset of Linux arm64 syscalls** | Upstream binaries run without a rebuild. It is a compatible interface, not a Linux port |
| D4 | **Interpreter first, JIT second** | The interpreter is the correctness reference. The JIT must match it |
| D5 | **One wasm module, one shared memory** for kernel and guests | Syscalls are function calls; `fork`, shared `mmap` and futexes become simple |
| D6 | **Workers are CPUs, not processes** | Processes are only data, so they are cheap to create, stop and inspect |
| D7 | **No JSPI, no asyncify** | Guest state is explicit, so nothing needs a suspended wasm stack. Fewer browser requirements |
| D8 | Kernel and emulator also **run natively** | Fast tests and debugging without a browser |
| D9 | **No GPL/AGPL code** in the engine | Stay Apache-2.0. Do not copy from unkernel, gex, Kandelo, Linux or QEMU |
| D10 | Node is **an ordinary program** | No Node code in the OS. `/bin/node` is an upstream arm64 build |

### 2.1 Compared with Linux and BSD

Linux and BSD manage a whole machine. Here the browser and the real OS below it
already do that, so we keep only what programs can see.

| Area | Linux / BSD | WorkerOS |
|---|---|---|
| Hardware, drivers, interrupts | Core job | **None:** the browser provides services |
| CPU | Runs programs directly | Emulator |
| CPU scheduling | Fair, real-time, many cores and NUMA | Simple time slices over a few workers |
| Memory | Hardware page tables, swap, page reclaim | Software page tables, fixed budget, no swap |
| Storage | Many disk filesystems, block layer | One filesystem over OPFS, on-demand images |
| Network | Full TCP/IP, routing, firewall | Loopback sockets, HTTP through `fetch` |
| Users and security | Many users, permissions, namespaces or jails | One user; one instance per trust level |
| Boot | Firmware, init, services | Load the module, start a program |
| Kernel extensions | Modules, eBPF | None |
| Processes, `fork`, signals, pipes, PTYs | Yes | **Yes, same behaviour** |
| Files, `mmap`, threads, `poll`/`epoll` | Yes (BSD uses `kqueue`) | **Yes, same behaviour** (`epoll`) |

Rule for new features: **add it only if a planned program needs it and the
browser does not already do it.**

What we optimise for instead of machine load: download size, start time, idle
memory, the cost of emulated memory access, and few trips to the host worker.

## 3. Architecture

```
 page            │ SDK (JS): thin client, no kernel state
─────────────────┼──────────────────────────────────────────────
 host worker     │ boots the module; async browser work:
                 │ OPFS, fetch, image chunks, timers, preview bridge
─────────────────┼──────────────────────────────────────────────
 vCPU worker 0…N │ loop: pick a thread → run ARM64 → handle syscall
─────────────────┼──────────────────────────────────────────────
 shared wasm     │ kernel state · page frames · CPU contexts
 memory          │ request/completion rings to the host worker
```

**Until M6 there is one worker.** `engine.js` holds the kernel, runs all programs in
turns and does the host work in between. It needs no shared memory and no special
headers. The page sees the same SDK either way. The rest of this section describes
the design with several vCPUs.

- All workers instantiate the **same module** on the **same memory**.
- The page never touches kernel memory and never blocks.
- Default vCPUs: `min(4, hardwareConcurrency - 1)`, at least 1.
- Requires cross-origin isolation (COOP/COEP) for `SharedArrayBuffer`.

### 3.1 Scheduling

- A guest thread is a record: registers, signal state, address space, wait state.
- A vCPU takes a runnable thread, runs it for a time slice (counted in guest
  instructions), then puts it back.
- With nothing to run, a vCPU parks in `Atomics.wait`.
- **Kernel code never blocks mid-syscall.** A syscall that must wait records its
  wait condition, marks the thread blocked and returns to the scheduler. On
  wake-up the syscall is retried or completed. Timeouts store an absolute deadline.
- Stopping a process sets a flag checked at block boundaries. Workers are not
  terminated to kill a guest.

### 3.2 Locking

- Start with **one kernel lock**. Guest code runs outside it.
- Split it only when a profile shows contention: futex and scheduler first,
  then memory, then files.

## 4. CPU emulator (`workeros-cpu`)

### 4.1 Instruction set

- ARMv8.0-A user mode (EL0), including floating point and NEON.
- Report only what we implement through `AT_HWCAP`, so programs choose
  supported paths. Add LSE atomics, CRC32 and crypto later, if measured useful.
- An unknown instruction raises `SIGILL` and logs its address and encoding.

### 4.2 Phase 1: interpreter

- Decode each basic block once into compact operations and cache it.
- Registers live in shared memory at fixed offsets, a layout the JIT also uses.
- Block cache is keyed by address space and guest address.

### 4.3 Self-modifying code (needed for V8)

- V8 writes code, then runs `IC IVAU` and barriers. Those invalidate the
  affected cached blocks on every vCPU.
- Removing execute permission or unmapping also invalidates.
- This is built and tested **in phase 1**, because the JIT depends on it.

### 4.4 Precise behaviours that must be right

| Area | Rule |
|---|---|
| Atomics | Acquire/release and exclusives map to wasm atomics. Store-exclusive uses compare-and-swap |
| Fused multiply-add | Exact result, in software. Wasm has no exact equivalent |
| NaN and rounding modes | Follow ARM rules, not the host's NaN choice |
| Faults | Report the exact instruction and address. Go and V8 rely on this |
| Signals | Delivered between instructions, with a complete register frame |

### 4.5 Phase 2: JIT

- Hot regions compile to small wasm modules, batched several functions at a time.
- A JIT region has one contract: load registers, run, store registers, return
  the next address and a reason. It can always fall back to the interpreter.
- Compilation is synchronous inside a worker. Compiled modules are shared with
  other vCPUs; each vCPU instantiates them itself.
- Code memory has a budget. When full, drop cold regions.
- `jit: false` stays supported permanently, for debugging.

## 5. Memory

- 4 KiB guest pages, 48-bit guest addresses, page tables per address space.
- One physical frame pool inside the shared memory, with reference counts.
- Each vCPU has a software TLB.
- Unmapping frees frames only after every vCPU using that address space has
  passed a safe point.
- `fork` copies page tables and marks pages copy-on-write.
- Large reservations (V8, Go) cost nothing until touched.
- Private file mappings are read when first touched. Those pages are cached by
  content and shared by all processes. `MAP_SHARED` file mappings, `read` and
  `write` always see the same data.
- Browser limits: 4 GiB maximum, and wasm memory never shrinks. Default budget
  1 GiB, set at boot. One budget
  covers all programs. A program that touches new memory when none is left is
  stopped, as with Linux's out-of-memory handling.

## 6. Kernel interface

### 6.1 Rules

- Linux arm64 syscall numbers, struct layouts and error numbers.
- `docs/syscalls.md` lists every supported call and its limits. CI checks that
  the list matches the code.
- Anything else returns `ENOSYS` and appears in the trace log. **Never fake success.**
- `uname` reports `Linux`, because libc and language runtimes check it. The
  release string contains `workeros`.
- One user (uid 1000). Permission bits are stored, but only execute and
  read-only are enforced.

### 6.2 Syscalls by stage

| Stage | Calls |
|---|---|
| **A: start** | `read write writev openat close lseek fstat newfstatat mmap munmap mprotect brk exit exit_group clock_gettime getrandom uname set_tid_address` |
| **B: processes** | `clone execve wait4 pipe2 dup dup3 fcntl kill tgkill rt_sig* sigaltstack futex nanosleep getpid getppid setpgid setsid ioctl(tty) chdir getcwd getdents64 mkdirat unlinkat renameat2 symlinkat linkat readlinkat faccessat fchmodat utimensat ftruncate prlimit64 sched_yield sched_getaffinity` |
| **C: runtimes** | `epoll_* eventfd2 ppoll pselect6 pread64 pwrite64 statx madvise mremap msync prctl getrusage sysinfo waitid inotify_* flock fsync memfd_create timerfd_* close_range` |
| **D: network** | `socket bind listen accept4 connect sendto recvfrom sendmsg recvmsg socketpair shutdown getsockopt setsockopt getsockname getpeername` |

Deliberately `ENOSYS`: `io_uring_*`, `rseq`, `clone3`, `bpf`, `mount`,
`unshare`, `ptrace`. Runtimes are expected to fall back; each fallback gets a test.

### 6.3 Programs

- ELF64 AArch64, static and dynamic (through the program's own loader).
- `#!` scripts. Correct auxiliary vector, and a signal-return page.
- Reference C library: **musl**. glibc programs are a later stretch goal.

### 6.4 Files

- Two layers: a **read-only base image** loaded on demand, and a **writable layer**.
- Content-addressed chunks, persisted to OPFS; snapshots and restore.
- Saved state is one append-only log (`store.js`): contents first, then the file
  tree that uses them. The last complete tree counts, so an interrupted save never
  leaves a mixture. `fsync` returns only after a save.
- `/tmp` is memory only.
- `/dev`: `null zero full random urandom tty ptmx pts fd shm`.
- `/proc`: only what runtimes read, such as `self/{exe,maps,fd,stat,status,cmdline}`,
  `cpuinfo` and `meminfo`.

### 6.5 Terminals

- Real PTYs with line discipline, job control and window size.

## 7. Networking

Browsers have no raw TCP, so networking has three separate paths.

| Path | How | Needs a server? |
|---|---|---|
| **Inside the OS** | Loopback TCP and Unix sockets in the kernel | No |
| **Out, default** | HTTP gateway inside the OS turns requests into `fetch` | No, but the site must allow CORS |
| **Out, optional** | TCP over WebSocket to a relay the user hosts | Yes, self-hosted |

- **DNS:** a built-in resolver gives each name a synthetic address, so the
  kernel knows which host a connection is for.
- **HTTPS through the gateway:** programs do TLS themselves, so the gateway
  ends TLS locally with a certificate authority created at boot and trusted only
  inside the OS. The key never leaves the tab. Programs that pin certificates
  need the relay.
- **Policy:** egress is denied unless allowed by host. Every connection is logged.
- **Secrets:** the guest can hold a placeholder and the gateway inserts the real
  key for one allowed host, so agent code never sees it.

### 7.1 Previews

- A service worker forwards HTTP to the chosen guest port.
- Service workers cannot intercept WebSockets, so a small injected script
  bridges them. Hot reload depends on this.
- Previews of untrusted code run on a **separate origin** from the host app.

## 8. SDK

One package, `@opentf/workeros`, with no framework dependency.

```js
import { boot } from "@opentf/workeros";

const os = await boot({
  add: ["node"],                  // add-ons to the built-in shell and tools
  memory: "1GiB",
  persist: "my-project",          // omit for a throwaway sandbox
  network: { allow: ["registry.npmjs.org"] },
});

await os.fs.write("/work/app.js", code);

const p = await os.spawn("node", ["app.js"], { cwd: "/work", timeout: 30_000 });
for await (const chunk of p.stdout) show(chunk);
const { code: exit, reason } = await p.exited;

const term = await os.terminal({ cols: 100, rows: 30 });
const url = await os.preview(3000);
const snap = await os.snapshot();
await os.restore(snap);
await os.shutdown();
```

- The package is the whole OS: kernel, emulator, dash, coreutils and grep. `boot()`
  works without options.
- `add` takes names of add-ons or URLs of images. `addOns` says where names are
  found, for apps that host the files themselves.
- Not there yet: `network` and `preview` (M5), `snapshot` and `restore` (M7).
- Limits per sandbox and per process: memory, CPU time, processes, open files, disk.
- `exited.reason` says why a process ended: exit, signal, timeout or memory.
- `os.trace()` streams syscalls for debugging.

## 9. Security

- The browser sandbox is the outer boundary. The emulator's memory checks are
  the inner one: a guest only reaches pages mapped for it.
- An emulator bug could expose the kernel's shared memory, so it could expose
  other guests in the **same** instance. Use one instance per trust level.
- Guest code never runs as JavaScript in the page.
- Not claimed: protection from timing side channels.
- Fuzz the instruction decoder, ELF loader, syscall arguments and image reader.

## 10. Images

- **`base`** ships inside the SDK package: dash as the shell, our coreutils
  (`crates/wsh-utils`) and grep (`crates/wsh-grep`). toybox only fills gaps such as
  `sed`, `find`, `ps` and `tar`. No GPL programs.
- **Add-ons**, one image each: `bash`, `node`, `python`, later `git` and others. Each
  works on its own and with the others, so each brings the same glibc.
- Built by `images/` from pinned upstream arm64 releases with recorded checksums, and
  shipped with their licences and where the source is. The programs are not changed.
- An image is an index and compressed pieces of 256 KiB. Any static web server can
  offer them; no range requests are needed. Only pieces that are used are loaded, and
  the browser keeps them for later visits and for use without a network.
- Contents are checked against their SHA-256 hashes. The index is trusted, so it must
  come from a server the app trusts.
- Not decided: where the project hosts add-ons. GitHub Pages allows use from other
  sites; GitHub Releases does not.
- Git is GPL-2.0: a separate program in an optional image, shipped with its
  licence and source offer. This does not affect the engine's licence.

## 11. Repository layout

```
crates/workeros-cpu       ARM64 decoder, interpreter, later the JIT
crates/workeros-kernel    processes, memory, files, tty, sockets, syscalls
crates/workeros-wasm      browser build: exports, worker entry, host rings
crates/workeros-cli       native runner: workeros run <elf>, --strace
packages/workeros         JS SDK, workers, service worker, OPFS
images/                   scripts and pins for the base system and add-ons
tests/                    guest programs and conformance suites
examples/terminal         minimal demo page
docs/                     syscalls.md, debugging.md
```

## 12. Existing code

Everything stays available in Git under the tag `v0-js-runtime`.

### Keep and adapt

| Code | Change needed |
|---|---|
| `vfs.rs`, `vfs/*`, `hash.rs` | Add mode bits, device and socket nodes, page access for `mmap`. On-demand chunks and snapshots fit §6.4 well |
| `tty.rs` | Add ptmx/pts and the Linux `termios` layout |
| `process.rs` | Replaced by `system.rs` in M2: threads, signals, address spaces and waiting |
| `net.rs` | Removed in M2; loopback sockets are written in M5 |
| `limits.rs` | Keep storage limits; memory, files and threads are limited by `Config` |
| `errno.rs` | Renumber: values are currently WASI's, not Linux's |
| Pipes in `syscall.rs` | Keep the bounded-pipe behaviour; rewrite the rest |
| `persistence.js`, `preview.js`, `preview-http.js` | Adapt to the new host worker |
| `crates/wsh-utils`, `crates/wsh-grep` | Rebuild for ARM64 instead of WASI; drop the WASI `PWD` workaround. `wsh-utils` needs an ARM64 C compiler, because a dependency builds C |
| The 19 JS commands in `packages/workeros-coreutils` | Keep the commands, not the JS: they call the old in-worker API. Add the matching `uu_*` crates (`cat cp cut echo env false head ls mkdir mv pwd rm seq sort tail tr true uniq wc`) to `wsh-utils`, then remove the package |

### Remove

| Code | Replaced by |
|---|---|
| `packages/workeros-programs` (~22,000 lines) | Upstream Node, npm and tools |
| `kernel/src/shell/*` (~2,100 lines) | dash as `/bin/sh`; its parser returns in wsh (M3.5) |
| `resolver.rs`, `ringbuf.rs`, `caps.rs` | ELF loader, shared memory, network policy |
| `crates/workeros-codec`, `workeros-node-bundler` | Not needed |
| Rest of `packages/workeros-web` | `workeros-wasm` and `packages/workeros` |
| `packages/workeros-desktop`, `playground` | `examples/terminal` |
| Old design documents, `ci/grep-gate.sh` | This spec |

`website` stays, now on AFW, with a playground built on the SDK.

## 13. Plan

Each milestone ends with a check that must pass before the next one starts.

### Phase 1: a correct OS, interpreter only

**M0 · Reset** (done)
- Tag the current state, remove the code above, create the new layout, new CI.
- *Done when:* the workspace builds and the kept kernel tests pass.

**M1 · CPU** (done)
- Decoder and interpreter; ELF loader; stage A syscalls; native runner.
- Compare results with QEMU, used only as an external test tool.
- *Done when:* static Rust and C programs run natively, and randomised
  instruction tests match QEMU.

**M2 · Processes** (done)
- Page tables, copy-on-write `fork`, `execve`, threads, futexes, signals, pipes,
  terminals. Stage B syscalls.
- dash is the first test shell, then unmodified bash.
- *Done when:* dash and our coreutils work interactively, a Go program using
  goroutines runs, and stress tests of `fork` and threads pass repeatedly.

**M3 · Browser** (done, except saving in Safari, which is not tested yet)
- SDK, on-demand images, OPFS and the terminal demo (`examples/terminal`).
- One engine worker runs the kernel and all programs, so pages need no special
  headers. Shared memory and more vCPUs moved to M6, because they add speed only.
- *Done when:* the M2 tests pass in Chromium, Firefox and WebKit, and files
  survive a reload. Playwright's WebKit has no OPFS, so saving there needs a check
  in Safari itself.

**M3.5 · wsh**
- Our own interactive shell, an ordinary Rust program with no special kernel
  support. It starts from the parser in the `v0-js-runtime` tag. History, arrow
  keys, tab completion and clear errors come first; it is not a full POSIX shell.
- dash stays `/bin/sh`, because npm scripts and Git hooks need exact POSIX
  behaviour. bash is an optional package.
- *Done when:* wsh gives the same results as dash on a shared set of scripts,
  and works interactively on a terminal.

**M4 · Runtimes** (done, except passing descriptors)
- Dynamic linking, stage C syscalls, code invalidation under real V8 load.
- Programs and libraries are read page by page when used, and shared between
  processes.
- *Done when:* upstream Node and Python run scripts, files, child processes and
  threads. Node is tested both normally and with `--jitless`.
- Moved to M5: named Unix sockets and passing descriptors over them. Python's
  `multiprocessing` needs them unless it is told to use `fork`.

**M5 · Network and previews**
- Loopback, DNS, gateway, policy, previews, WebSocket bridge, optional relay.
- *Done when:* `npm install` works with no server of ours, and Express and Go
  `net/http` apps open in a preview.

### Phase 2: make it smooth

**M6 · JIT**
- Hot-region JIT, module cache, code budget, profiling tools.
- Shared-memory build with several vCPU workers (§3).
- *Done when:* every earlier test passes with the JIT on and off with the same
  results, and the §14 speed targets are met.

### Phase 3: ready for use

**M7 · Agents and 1.0**
- Git, ripgrep, one open-source terminal agent, Vite with hot reload, secrets,
  snapshots in the SDK, documentation.
- *Done when:* an agent edits a Vite app in the browser, runs its tests, and the
  preview updates.

## 14. Targets

These are goals. The M4 measurements are below.

M1 baseline, interpreter only, on one development machine: about 70–100 million
guest instructions per second natively and 40–70 million as wasm in Node. The CPU,
kernel and native runner together are a 315 KB wasm file, uncompressed.

| Measure | Target |
|---|---|
| Engine download (compressed) | ≤ 1.5 MB |
| Boot to shell, cached | ≤ 1 s |
| Idle memory, base image | ≤ 64 MB |
| `node -e "1"`, phase 1 / phase 2 | ≤ 10 s / ≤ 2 s |
| `python3 -c "1"`, phase 1 / phase 2 | ≤ 3 s / ≤ 1 s |
| 100 idle processes | No extra workers |

M4, interpreter only, in Playwright's browsers on one development machine with a
local server. The first start includes boot and loading 21.5 MB for Node and 6.4 MB
for Python. The last column is a new system with the pieces in the browser's cache;
Playwright's WebKit keeps no cache.

| First start, again, new system | Chromium | WebKit | Firefox |
|---|---|---|---|
| `node -e 1` | 6.3 s, 2.1 s, 4.1 s | 5.8 s, 2.4 s, 4.8 s | 24.7 s, 13.8 s, 17.8 s |
| `python3 -c 1` | 1.7 s, 1.0 s, 1.3 s | 1.9 s, 1.3 s, 3.1 s | 6.4 s, 4.3 s, 6.2 s |

Playwright's Firefox runs our interpreter about six times slower than an installed
Firefox does.

## 15. Testing

- **Native first:** most tests run with `cargo test`, without a browser.
- **CPU:** per-instruction and random-block comparison against QEMU.
- **JIT:** run the same program with the JIT on and off, and compare registers and output.
- **System:** musl's libc-test, then selected Go, Python and Node test suites.
  Publish pass counts, including failures and skips.
- **Browser:** Playwright on three engines, for boot, terminals, persistence and previews.
- **Speed and size:** tracked in CI, with a warning on regressions.

## 16. Risks

| Risk | Response |
|---|---|
| Interpreter too slow for Node | Expected. Phase 1 proves correctness. If M4 misses its target badly, move the JIT ahead of M5 |
| V8 JIT inside our JIT: constant recompiling | Interpret new code first and only compile what stays hot. `--jitless` is the fallback |
| Rare CPU or threading bugs | QEMU comparison, JIT on/off comparison, deterministic single-vCPU mode |
| Shared memory limits on mobile | Smaller default budget. Desktop browsers come first |
| Sites without CORS | Clear error, plus the optional self-hosted relay |
| Scope growth | A syscall is added only when a program on the plan needs it |

## 17. Open questions

1. Which open-source agent is the M7 target?
2. Is mobile Safari required for 1.0? This spec assumes no.
