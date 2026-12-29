<div align="center">

# WorkerOS

</div>

> A minimal, headless, Unix-like OS for browser workers, designed to run real
> ARM64 programs unmodified: Node, Python, Go, Rust, Git and shells.

**Status: in development.** The official ARM64 builds of Node 26 and Python 3.14
run in Chromium, Firefox and WebKit, as do Go programs, bash, dash and our
coreutils. They have processes, threads, signals, terminals and saved files. There
is no networking yet, and Node takes some seconds to start. The design, plan and
progress gates are in [SPEC.md](SPEC.md); supported system calls are in
[docs/syscalls.md](docs/syscalls.md).

## How it works

- Your web app owns the UI and embeds WorkerOS as a library.
- Our Rust kernel provides processes, memory, files, terminals and sockets.
- An ARM64 emulator runs programs, first as an interpreter and later with a JIT.
- Everything runs in the browser, and you can host all of it yourself.

## Repository

| Path | What it is |
|---|---|
| `crates/workeros-cpu` | ARM64 emulator |
| `crates/workeros-kernel` | Kernel |
| `crates/workeros-wasm` | Browser build |
| `crates/workeros-cli` | Native runner for tests and debugging |
| `crates/wsh-utils`, `crates/wsh-grep` | Coreutils and `grep` |
| `packages/workeros` | JavaScript SDK |
| `images` | Scripts for the built-in programs and the add-ons bash, Node and Python |
| `examples/terminal` | bash in a browser tab |
| `website` | Website |

## Develop

Tasks run with [tsr](https://tsr.opentechf.org) and JavaScript packages install with
pnpm. Tasks that run ARM64 programs need Docker and Go.

```sh
tsr test           # kernel, CPU and SDK tests
tsr check          # lint and the wasm build
tsr test-cpu       # compare random instructions with QEMU
tsr test-guest     # C, Rust and Go programs, dash and bash
tsr test-browser   # the same programs in three browsers
tsr test-runtimes  # Node and Python, natively and in three browsers

tsr demo           # bash in a browser tab, on http://localhost:8080/
tsr site           # the website, on http://localhost:5173/
```

`tsr --list` shows all tasks. To run a program without a browser:

```sh
cargo run --release -p workeros-cli -- run ./hello one two

# Make a small ARM64 system in ./root and open its shell (needs `tsr tools`)
images/files.sh root base bash
cargo run --release -p workeros-cli -- run --root root /bin/bash

# Add Node and Python (downloads the official builds)
images/files.sh root node python
cargo run --release -p workeros-cli -- run --root root /usr/local/bin/node
```

## Earlier design

The first version ran JavaScript and WASI programs directly, with its own Node
compatibility layer. It is preserved under the Git tag `v0-js-runtime`.

## License

Apache-2.0. See [NOTICE](./NOTICE) for attribution.
