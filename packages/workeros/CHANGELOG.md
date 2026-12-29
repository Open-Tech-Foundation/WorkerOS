# Changelog — @opentf/workeros

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Added
- `boot()` starts WorkerOS in a worker: run programs with `exec`, `spawn` and
  `terminal`, use files through `os.fs`, and limit time, memory and processes.
- Images made by `workeros image` load on demand, down to the parts of a program that
  run. Requests start small and grow while files are read in order.
- `persist` saves files in the browser's private file system (OPFS), and
  `deleteSaved` deletes them.
- Type definitions.

### Removed
- The IndexedDB store of the first design.
