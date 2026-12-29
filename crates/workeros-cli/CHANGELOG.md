# Changelog — workeros-cli

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Added
- `workeros run [--trace] [--stats] <program> [args]` runs an ARM64 program on the
  WorkerOS kernel.
- `--root DIR` starts with a copy of a folder as the file system.
- Programs get a real terminal when run from one; `--tty` and `--no-tty` choose.
  The window size is read once, at the start.
- `workeros image <dir> <out>` makes an image for the browser build: an
  index and compressed pieces, named by their contents.
- `--slice N` changes how long a thread runs per turn, for testing.
