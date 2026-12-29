//! # workeros-kernel
//!
//! The WorkerOS kernel (see `SPEC.md`): processes, threads, memory, files, pipes,
//! signals and terminals, behind Linux arm64 system calls.
//!
//! It is pure Rust with no browser dependency, so it is tested natively with
//! `cargo test`. Browser bindings live in `workeros-wasm`.
//!
//! Start at [`System`]: it owns everything, and [`System::run`] is the scheduler.

pub mod elf;
pub mod errno;
pub mod file;
pub mod hash;
pub mod host;
pub mod hosted;
pub mod limits;
mod locks;
mod mapped;
pub mod mm;
pub mod signal;
mod sys;
pub mod system;
pub mod tty;
pub mod vfs;
mod watch;

pub use host::{Host, Input, Stream};
pub use sys::SYSCALLS;
pub use system::{Config, Event, System};
