# Changelog — workeros-cpu

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Added
- **ARMv8.0-A user-mode interpreter:** integer, floating point, NEON, exclusives
  and cache maintenance, with a cache of decoded blocks. Random single
  instructions are compared with QEMU, and `tests/golden.bin` keeps 20,000 of
  those results for `cargo test`.
- `Cpu` can be cloned for `fork`, and `clear_exclusive` ends an exclusive access.

### Known limits
- Rounding is always to nearest. `FPCR` modes are stored but not applied, and
  `FPSR` reports only saturation.
- No LSE atomics, CRC32 or cryptography instructions; they are not advertised.
