//! # workeros-cpu
//!
//! AArch64 user-mode (EL0) emulator. See `SPEC.md` §4.
//!
//! M0 defines only the register file. The decoder and interpreter are M1.

/// Registers of one guest thread.
///
/// The layout is fixed (`repr(C)`): the interpreter and the later JIT both
/// address these fields by offset in shared memory.
#[repr(C, align(16))]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CpuState {
    /// NEON and floating-point registers `v0`–`v31`.
    pub v: [u128; 32],
    /// General registers `x0`–`x30`.
    pub x: [u64; 31],
    pub sp: u64,
    pub pc: u64,
    /// Thread pointer (`TPIDR_EL0`), used for thread-local storage.
    pub tpidr: u64,
    /// Condition flags, in bits 31–28 as in the `NZCV` register.
    pub nzcv: u32,
    pub fpcr: u32,
    pub fpsr: u32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    /// Generated code will embed these offsets, so a change must be deliberate.
    #[test]
    fn register_layout_is_fixed() {
        assert_eq!(offset_of!(CpuState, v), 0);
        assert_eq!(offset_of!(CpuState, x), 512);
        assert_eq!(offset_of!(CpuState, sp), 760);
        assert_eq!(offset_of!(CpuState, pc), 768);
        assert_eq!(offset_of!(CpuState, tpidr), 776);
        assert_eq!(offset_of!(CpuState, nzcv), 784);
        assert_eq!(offset_of!(CpuState, fpcr), 788);
        assert_eq!(offset_of!(CpuState, fpsr), 792);
    }
}
