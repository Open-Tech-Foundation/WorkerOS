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

/// `FPSR.QC`: a saturating instruction saturated.
pub const FPSR_QC: u32 = 1 << 27;

impl CpuState {
    /// Read a register, where 31 means the zero register.
    #[inline(always)]
    pub fn get(&self, r: u8) -> u64 {
        if r == 31 { 0 } else { self.x[r as usize] }
    }
    /// Write a register, where 31 means the zero register.
    #[inline(always)]
    pub fn set(&mut self, r: u8, v: u64) {
        if r != 31 {
            self.x[r as usize] = v;
        }
    }
    /// Read a register, where 31 means the stack pointer.
    #[inline(always)]
    pub fn get_sp(&self, r: u8) -> u64 {
        if r == 31 { self.sp } else { self.x[r as usize] }
    }
    /// Write a register, where 31 means the stack pointer.
    #[inline(always)]
    pub fn set_sp(&mut self, r: u8, v: u64) {
        if r == 31 { self.sp = v } else { self.x[r as usize] = v }
    }

    /// Evaluate a condition code.
    #[inline]
    pub fn cond(&self, c: u8) -> bool {
        let f = self.nzcv;
        let (n, z, cf, v) = (f >> 31 & 1, f >> 30 & 1, f >> 29 & 1, f >> 28 & 1);
        let r = match c >> 1 {
            0 => z == 1,
            1 => cf == 1,
            2 => n == 1,
            3 => v == 1,
            4 => cf == 1 && z == 0,
            5 => n == v,
            6 => n == v && z == 0,
            _ => return true,
        };
        r != (c & 1 == 1)
    }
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
