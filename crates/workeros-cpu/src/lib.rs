//! # workeros-cpu
//!
//! AArch64 user-mode (EL0) emulator for ARMv8.0-A. See `SPEC.md` §4.
//!
//! [`decode`](decode::decode) turns an instruction word into an [`Op`](decode::Op),
//! [`Cpu::run`] executes cached blocks of them, and guest memory is reached only
//! through the [`Mem`] trait. The crate knows nothing about syscalls: `SVC` just
//! ends the run and the kernel takes over.

pub mod decode;
mod exec;
pub mod fp;
mod mem_ops;
mod simd;
mod state;

pub use exec::{BlockCache, Cpu, Exit};
pub use state::CpuState;

/// What a guest was trying to do when memory refused it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
    Execute,
}

/// A failed guest memory access.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fault {
    pub addr: u64,
    pub access: Access,
}

/// Guest memory, as seen by one thread. Values are little-endian byte arrays.
pub trait Mem {
    fn load<const N: usize>(&mut self, addr: u64) -> Result<[u8; N], Fault>;
    /// Either stores every byte or faults without storing any.
    fn store<const N: usize>(&mut self, addr: u64, v: [u8; N]) -> Result<(), Fault>;
    /// Atomically replace `old` with `new`. Returns whether it matched.
    fn cas<const N: usize>(&mut self, addr: u64, old: [u8; N], new: [u8; N]) -> Result<bool, Fault>;
    /// Read an instruction. `addr` is 4-byte aligned.
    fn fetch(&mut self, addr: u64) -> Result<u32, Fault>;
}
