# Changelog — @opentf/workeros

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Added
- `boot()` starts WorkerOS in a worker: run programs with `exec`, `spawn` and
  `terminal`, use files through `os.fs`, and limit time, memory and processes.
- `boot()` starts a complete system: a shell, coreutils and grep are in the package.
- `add` puts add-ons such as `node` on top, by name or URL. `addOns` says where they are.
- Programs load on demand, in small compressed pieces that the browser keeps. They
  work from any static server, and later without a network.
- `persist` saves files in the browser's private file system (OPFS), and
  `deleteSaved` deletes them.
- Type definitions.

### Removed
- The IndexedDB store of the first design.
