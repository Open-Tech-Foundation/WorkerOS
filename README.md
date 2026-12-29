<div align="center">

# WorkerOS

</div>

> A minimal, headless, Unix-like OS for browser workers, designed to run real
> ARM64 programs unmodified: Node, Python, Go, Rust, Git and shells.

**Status: in development.** dash, bash, our coreutils and Go programs run in
Chromium, Firefox and WebKit, with processes, threads, signals, pipes, terminals
and saved files. Node and Python are next. There is no networking yet. The design, plan and progress gates
are in [SPEC.md](SPEC.md); supported system calls are in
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
| `examples/terminal` | bash in a browser tab |
| `website` | Website |

## Develop

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build -p workeros-wasm --release --target wasm32-unknown-unknown

# Run an ARM64 program
cargo run --release -p workeros-cli -- run ./hello one two

# Make a small ARM64 system in ./root and open its shell (needs the image below)
tests/guest/root.sh root
cargo run --release -p workeros-cli -- run --root root /bin/bash
```

Try it in a browser (needs the image below, Node and npm):

```sh
examples/terminal/run.sh    # then open http://localhost:8080/
```

Comparing with QEMU and Linux needs Docker and Go:

```sh
docker build -t workeros-test-tools tests/toolchain
tests/toolchain/cpudiff.sh 400000 1   # random instructions
tests/guest/run.sh                    # C, Rust and Go programs, dash and bash
tests/browser/run.sh                  # the same programs in three browsers
```

## Earlier design

The first version ran JavaScript and WASI programs directly, with its own Node
compatibility layer. It is preserved under the Git tag `v0-js-runtime`.

## License

Apache-2.0. See [NOTICE](./NOTICE) for attribution.
