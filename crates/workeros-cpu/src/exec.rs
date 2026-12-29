//! The interpreter loop and integer instructions.

use crate::decode::{decode, LogicOp, Op, SysReg};
use crate::state::{CpuState, FPSR_QC};
use crate::{Fault, Mem};
use std::collections::HashMap;
use std::rc::Rc;

/// Why [`Cpu::run`] returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// The instruction budget is used up.
    Budget,
    /// `SVC`: a syscall. `pc` is already past the instruction.
    Syscall,
    /// `BRK`. `pc` is at the instruction.
    Break(u16),
    /// An unknown instruction. `pc` is at the instruction.
    Undefined(u32),
    /// A memory access failed. `pc` is at the instruction.
    Fault(Fault),
}

/// Why one instruction did not complete normally.
pub(crate) enum Stop {
    Undefined,
    Fault(Fault),
}
impl From<Fault> for Stop {
    fn from(f: Fault) -> Self {
        Stop::Fault(f)
    }
}
pub(crate) type Step = Result<(), Stop>;

/// Decoded blocks, by guest address. One per address space.
#[derive(Default)]
pub struct BlockCache {
    blocks: HashMap<u64, Rc<[Op]>>,
    /// Direct-mapped copies of recently used blocks, checked first.
    recent: Vec<Option<(u64, Rc<[Op]>)>>,
}

const RECENT: usize = 4096;
fn recent_slot(pc: u64) -> usize {
    (pc >> 2) as usize % RECENT
}

const MAX_BLOCK: usize = 64;
const PAGE: u64 = 4096;

impl BlockCache {
    /// Forget everything. Call this when executable mappings change.
    pub fn clear(&mut self) {
        self.blocks.clear();
        self.recent.clear();
    }

    /// Forget blocks that overlap the 64-byte cache line holding `addr`.
    pub fn invalidate_line(&mut self, addr: u64) {
        let line = addr & !63;
        // A block never crosses a page, so only starts in this page can overlap.
        let mut at = (line & !(PAGE - 1)).max((line + 4).saturating_sub(MAX_BLOCK as u64 * 4));
        while at < line + 64 {
            if self.blocks.get(&at).is_some_and(|b| at + b.len() as u64 * 4 > line) {
                self.blocks.remove(&at);
                if let Some(r) = self.recent.get_mut(recent_slot(at)) {
                    *r = None;
                }
            }
            at += 4;
        }
    }

    #[inline]
    fn get<M: Mem>(&mut self, pc: u64, m: &mut M) -> Result<Rc<[Op]>, Fault> {
        if let Some(Some((at, b))) = self.recent.get(recent_slot(pc)) {
            if *at == pc {
                return Ok(b.clone());
            }
        }
        let b = match self.blocks.get(&pc) {
            Some(b) => b.clone(),
            None => self.decode_block(pc, m)?,
        };
        if self.recent.is_empty() {
            self.recent.resize(RECENT, None);
        }
        self.recent[recent_slot(pc)] = Some((pc, b.clone()));
        Ok(b)
    }

    fn decode_block<M: Mem>(&mut self, pc: u64, m: &mut M) -> Result<Rc<[Op]>, Fault> {
        let mut ops = Vec::new();
        let mut at = pc;
        loop {
            // Only the first fetch may fault: later ones are in the same page.
            let op = decode(m.fetch(at)?);
            ops.push(op);
            at += 4;
            if op.ends_block() || ops.len() == MAX_BLOCK || at.is_multiple_of(PAGE) {
                break;
            }
        }
        let b: Rc<[Op]> = ops.into();
        self.blocks.insert(pc, b.clone());
        Ok(b)
    }
}

/// One guest thread's CPU.
#[derive(Default, Clone)]
pub struct Cpu {
    pub s: CpuState,
    /// The exclusive monitor: address, size in bytes, and the value loaded.
    pub(crate) exclusive: Option<(u64, u8, [u8; 16])>,
    /// Instructions executed so far.
    pub executed: u64,
}

pub(crate) fn mask32(sf: bool, v: u64) -> u64 {
    if sf { v } else { v as u32 as u64 }
}

/// Add with carry. Returns the result and the NZCV flags in bits 31–28.
#[inline]
fn add_carry(sf: bool, a: u64, b: u64, c: bool) -> (u64, u32) {
    if sf {
        let (r, c1) = a.overflowing_add(b);
        let (r, c2) = r.overflowing_add(c as u64);
        let v = ((a ^ r) & (b ^ r)) >> 63;
        (r, flags(r >> 63 == 1, r == 0, c1 | c2, v == 1))
    } else {
        let w = (a as u32 as u64) + (b as u32 as u64) + c as u64;
        let r = w as u32;
        let v = ((a as u32 ^ r) & (b as u32 ^ r)) >> 31;
        (r as u64, flags(r >> 31 == 1, r == 0, w >> 32 != 0, v == 1))
    }
}
#[inline]
fn flags(n: bool, z: bool, c: bool, v: bool) -> u32 {
    (n as u32) << 31 | (z as u32) << 30 | (c as u32) << 29 | (v as u32) << 28
}

fn shift(sf: bool, v: u64, kind: u8, amt: u32) -> u64 {
    if sf {
        match kind {
            0 => v << amt,
            1 => v >> amt,
            2 => ((v as i64) >> amt) as u64,
            _ => v.rotate_right(amt),
        }
    } else {
        let v = v as u32;
        (match kind {
            0 => v << amt,
            1 => v >> amt,
            2 => ((v as i32) >> amt) as u32,
            _ => v.rotate_right(amt),
        }) as u64
    }
}

/// Extend a register value as in `UXTB`..`SXTX`, then shift left.
pub(crate) fn extend(v: u64, ext: u8, amt: u8) -> u64 {
    let v = match ext {
        0 => v as u8 as u64,
        1 => v as u16 as u64,
        2 => v as u32 as u64,
        4 => v as i8 as u64,
        5 => v as i16 as u64,
        6 => v as i32 as u64,
        _ => v,
    };
    v << amt
}

fn bitfield(sf: bool, opc: u8, dst: u64, src: u64, r: u32, s: u32) -> u64 {
    let width = if sf { 64 } else { 32 };
    let ones = |n: u32| if n >= 64 { u64::MAX } else { (1u64 << n) - 1 };
    // The field is `len` bits wide and lands at bit `at`.
    let (val, len, at) = if s >= r {
        ((src >> r) & ones(s - r + 1), s - r + 1, 0)
    } else {
        ((src & ones(s + 1)) << (width - r), s + 1, width - r)
    };
    let out = match opc {
        0 => {
            let up = 64 - (at + len);
            (((val << up) as i64) >> up) as u64
        }
        1 => (dst & !(ones(len) << at)) | val,
        _ => val,
    };
    mask32(sf, out)
}

impl Cpu {
    /// Forget the exclusive monitor, as an exception return does.
    pub fn clear_exclusive(&mut self) {
        self.exclusive = None;
    }

    /// Run until something needs the kernel, or `budget` instructions pass.
    ///
    /// The budget is checked between blocks, so a run may pass it by a few dozen.
    pub fn run<M: Mem>(&mut self, m: &mut M, cache: &mut BlockCache, budget: u64) -> Exit {
        self.run_limited(m, cache, budget, MAX_BLOCK)
    }

    fn run_limited<M: Mem>(&mut self, m: &mut M, cache: &mut BlockCache, budget: u64, per_block: usize) -> Exit {
        let limit = self.executed + budget;
        while self.executed < limit {
            let pc = self.s.pc;
            if pc & 3 != 0 {
                return Exit::Fault(Fault { addr: pc, access: crate::Access::Execute });
            }
            let block = match cache.get(pc, m) {
                Ok(b) => b,
                Err(f) => return Exit::Fault(f),
            };
            for op in block.iter().take(per_block) {
                let at = self.s.pc;
                self.executed += 1;
                match *op {
                    Op::Svc => {
                        self.s.pc = at + 4;
                        return Exit::Syscall;
                    }
                    Op::Brk(n) => return Exit::Break(n),
                    Op::IcIvau { rt } => {
                        cache.invalidate_line(self.s.get(rt));
                        self.s.pc = at + 4;
                    }
                    ref op => {
                        // Branches overwrite this.
                        self.s.pc = at.wrapping_add(4);
                        if let Err(stop) = self.step(m, op, at) {
                            self.s.pc = at;
                            return match stop {
                                Stop::Fault(f) => Exit::Fault(f),
                                Stop::Undefined => Exit::Undefined(m.fetch(at).unwrap_or(0)),
                            };
                        }
                    }
                }
            }
        }
        Exit::Budget
    }

    /// Execute exactly one instruction, bypassing the cached block's tail.
    pub fn step_one<M: Mem>(&mut self, m: &mut M, cache: &mut BlockCache) -> Exit {
        self.run_limited(m, cache, 1, 1)
    }

    pub(crate) fn saturated(&mut self, yes: bool) {
        if yes {
            self.s.fpsr |= FPSR_QC;
        }
    }

    fn arith(&mut self, sf: bool, sub: bool, a: u64, b: u64) -> (u64, u32) {
        if sub { add_carry(sf, a, !b, true) } else { add_carry(sf, a, b, false) }
    }

    fn step<M: Mem>(&mut self, m: &mut M, op: &Op, pc: u64) -> Step {
        let s = &mut self.s;
        match *op {
            Op::Nop | Op::Fence => {}
            Op::Adr { rd, imm, page } => {
                let base = if page { pc & !0xfff } else { pc };
                s.set(rd, base.wrapping_add(imm as u64));
            }
            Op::AddImm { sf, sub, s: set, rd, rn, imm } => {
                let a = s.get_sp(rn);
                if set {
                    let (r, f) = self.arith(sf, sub, a, imm);
                    self.s.nzcv = f;
                    self.s.set(rd, r);
                } else {
                    let r = if sub { a.wrapping_sub(imm) } else { a.wrapping_add(imm) };
                    s.set_sp(rd, mask32(sf, r));
                }
            }
            Op::LogicImm { sf, op, rd, rn, imm } => {
                let a = mask32(sf, s.get(rn));
                let r = logic(op, a, imm);
                if op == LogicOp::Ands {
                    s.nzcv = logic_flags(sf, r);
                    s.set(rd, r);
                } else {
                    s.set_sp(rd, r);
                }
            }
            Op::MovN { sf, rd, imm } => s.set(rd, mask32(sf, !imm)),
            Op::MovZ { rd, imm } => s.set(rd, imm),
            Op::MovK { sf, rd, imm, shift } => {
                let v = (s.get(rd) & !(0xffff << shift)) | imm << shift;
                s.set(rd, mask32(sf, v));
            }
            Op::Bitfield { sf, opc, rd, rn, immr, imms } => {
                let v = bitfield(sf, opc, s.get(rd), mask32(sf, s.get(rn)), immr as u32, imms as u32);
                s.set(rd, v);
            }
            Op::Extr { sf, rd, rn, rm, lsb } => {
                let (hi, lo) = (s.get(rn), s.get(rm));
                let v = if sf {
                    (((hi as u128) << 64 | lo as u128) >> lsb) as u64
                } else {
                    ((hi << 32 | lo as u32 as u64) >> lsb) as u32 as u64
                };
                s.set(rd, v);
            }
            Op::LogicReg { sf, op, not, rd, rn, rm, sh, amt } => {
                let mut b = shift(sf, s.get(rm), sh, amt as u32);
                if not {
                    b = !b;
                }
                let r = mask32(sf, logic(op, s.get(rn), b));
                if op == LogicOp::Ands {
                    s.nzcv = logic_flags(sf, r);
                }
                s.set(rd, r);
            }
            Op::AddReg { sf, sub, s: set, rd, rn, rm, sh, amt } => {
                let (a, b) = (s.get(rn), shift(sf, s.get(rm), sh, amt as u32));
                let (r, f) = self.arith(sf, sub, a, b);
                if set {
                    self.s.nzcv = f;
                }
                self.s.set(rd, r);
            }
            Op::AddExt { sf, sub, s: set, rd, rn, rm, ext, amt } => {
                let (a, b) = (s.get_sp(rn), extend(s.get(rm), ext, amt));
                let (r, f) = self.arith(sf, sub, a, b);
                if set {
                    self.s.nzcv = f;
                    self.s.set(rd, r);
                } else {
                    self.s.set_sp(rd, r);
                }
            }
            Op::Adc { sf, sub, s: set, rd, rn, rm } => {
                let b = if sub { !s.get(rm) } else { s.get(rm) };
                let (r, f) = add_carry(sf, s.get(rn), b, s.nzcv >> 29 & 1 == 1);
                if set {
                    s.nzcv = f;
                }
                s.set(rd, r);
            }
            Op::Ccmp { sf, sub, imm, rn, rm, cond, nzcv } => {
                if s.cond(cond) {
                    let (a, b) = (s.get(rn), if imm { rm as u64 } else { s.get(rm) });
                    self.s.nzcv = self.arith(sf, sub, a, b).1;
                } else {
                    s.nzcv = (nzcv as u32) << 28;
                }
            }
            Op::Csel { sf, inv, inc, rd, rn, rm, cond } => {
                let v = if s.cond(cond) {
                    s.get(rn)
                } else {
                    let b = s.get(rm);
                    let b = if inv { !b } else { b };
                    b.wrapping_add(inc as u64)
                };
                s.set(rd, mask32(sf, v));
            }
            Op::Unary { sf, op, rd, rn } => {
                let a = s.get(rn);
                let w = a as u32;
                let r = match (op, sf) {
                    (0, true) => a.reverse_bits(),
                    (0, false) => w.reverse_bits() as u64,
                    (1, _) => mask32(sf, (a & 0x00ff_00ff_00ff_00ff) << 8 | (a >> 8) & 0x00ff_00ff_00ff_00ff),
                    (2, true) => a.swap_bytes().rotate_left(32),
                    (2, false) => w.swap_bytes() as u64,
                    (3, _) => a.swap_bytes(),
                    (4, true) => a.leading_zeros() as u64,
                    (4, false) => w.leading_zeros() as u64,
                    (_, true) => ((a ^ (a << 1)) | 1).leading_zeros() as u64,
                    (_, false) => ((w ^ (w << 1)) | 1).leading_zeros() as u64,
                };
                s.set(rd, r);
            }
            Op::Div { sf, signed, rd, rn, rm } => {
                let (a, b) = (s.get(rn), s.get(rm));
                let r = match (sf, signed) {
                    (true, false) => a.checked_div(b).unwrap_or(0),
                    (false, false) => (a as u32).checked_div(b as u32).unwrap_or(0) as u64,
                    (true, true) if b == 0 => 0,
                    (true, true) => (a as i64).wrapping_div(b as i64) as u64,
                    (false, true) if b as u32 == 0 => 0,
                    (false, true) => (a as i32).wrapping_div(b as i32) as u32 as u64,
                };
                s.set(rd, r);
            }
            Op::ShiftV { sf, sh, rd, rn, rm } => {
                let amt = s.get(rm) as u32 & if sf { 63 } else { 31 };
                let v = shift(sf, s.get(rn), sh, amt);
                s.set(rd, v);
            }
            Op::Madd { sf, sub, rd, rn, rm, ra } => {
                let p = s.get(rn).wrapping_mul(s.get(rm));
                let a = s.get(ra);
                let v = if sub { a.wrapping_sub(p) } else { a.wrapping_add(p) };
                s.set(rd, mask32(sf, v));
            }
            Op::MaddL { signed, sub, rd, rn, rm, ra } => {
                let (n, k) = (s.get(rn) as u32, s.get(rm) as u32);
                let p = if signed { (n as i32 as i64 * k as i32 as i64) as u64 } else { n as u64 * k as u64 };
                let a = s.get(ra);
                s.set(rd, if sub { a.wrapping_sub(p) } else { a.wrapping_add(p) });
            }
            Op::MulH { signed, rd, rn, rm } => {
                let (a, b) = (s.get(rn), s.get(rm));
                let v = if signed {
                    (a as i64 as i128 * b as i64 as i128) >> 64
                } else {
                    ((a as u128 * b as u128) >> 64) as i128
                };
                s.set(rd, v as u64);
            }
            Op::B { off, link } => {
                if link {
                    s.x[30] = pc.wrapping_add(4);
                }
                s.pc = pc.wrapping_add(off as u64);
            }
            Op::BCond { off, cond } => {
                if s.cond(cond) {
                    s.pc = pc.wrapping_add(off as u64);
                }
            }
            Op::Cbz { sf, nz, rt, off } => {
                if (mask32(sf, s.get(rt)) != 0) == nz {
                    s.pc = pc.wrapping_add(off as u64);
                }
            }
            Op::Tbz { nz, rt, bit, off } => {
                if (s.get(rt) >> bit & 1 == 1) == nz {
                    s.pc = pc.wrapping_add(off as u64);
                }
            }
            Op::Br { rn, link } => {
                let to = s.get(rn);
                if link {
                    s.x[30] = pc.wrapping_add(4);
                }
                s.pc = to;
            }
            Op::Clrex => self.exclusive = None,
            Op::Mrs { rt, reg } => {
                let v = match reg {
                    SysReg::Nzcv => s.nzcv as u64,
                    SysReg::Fpcr => s.fpcr as u64,
                    SysReg::Fpsr => s.fpsr as u64,
                    SysReg::Tpidr => s.tpidr,
                    SysReg::TpidrRo => 0,
                    // 64-byte lines; IC IVAU is required after writing code.
                    SysReg::Ctr => 0x8444_c004,
                    // DC ZVA clears 64 bytes.
                    SysReg::Dczid => 4,
                    // One tick per instruction would run at an uneven rate, but it
                    // is monotonic and needs no host clock. 1 GHz nominal.
                    SysReg::CntFrq => 1_000_000_000,
                    SysReg::CntVct => self.executed,
                };
                self.s.set(rt, v);
            }
            Op::Msr { rt, reg } => {
                let v = s.get(rt);
                match reg {
                    SysReg::Nzcv => s.nzcv = v as u32 & 0xf000_0000,
                    SysReg::Fpcr => s.fpcr = v as u32 & 0x07c0_0000,
                    SysReg::Fpsr => s.fpsr = v as u32 & 0x0800_009f,
                    SysReg::Tpidr => s.tpidr = v,
                    _ => return Err(Stop::Undefined),
                }
            }
            Op::Mem { .. } | Op::Pair { .. } | Op::Ordered { .. } | Op::LoadEx { .. } | Op::StoreEx { .. }
            | Op::DcZva { .. } | Op::MemSimd(_) => return self.memory(m, op, pc),
            Op::Fp(i) => return self.fp(i),
            Op::Simd(i) => return self.simd(i),
            Op::Undefined(_) | Op::Svc | Op::Brk(_) | Op::IcIvau { .. } => return Err(Stop::Undefined),
        }
        Ok(())
    }
}

fn logic(op: LogicOp, a: u64, b: u64) -> u64 {
    match op {
        LogicOp::And | LogicOp::Ands => a & b,
        LogicOp::Orr => a | b,
        LogicOp::Eor => a ^ b,
    }
}
fn logic_flags(sf: bool, r: u64) -> u32 {
    flags(r >> (if sf { 63 } else { 31 }) & 1 == 1, r == 0, false, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Access;

    /// Code only, from address 0.
    struct Code(Vec<u32>);
    impl Mem for Code {
        fn load<const N: usize>(&mut self, addr: u64) -> Result<[u8; N], Fault> {
            Err(Fault { addr, access: Access::Read })
        }
        fn store<const N: usize>(&mut self, addr: u64, _: [u8; N]) -> Result<(), Fault> {
            Err(Fault { addr, access: Access::Write })
        }
        fn cas<const N: usize>(&mut self, addr: u64, _: [u8; N], _: [u8; N]) -> Result<bool, Fault> {
            Err(Fault { addr, access: Access::Write })
        }
        fn fetch(&mut self, addr: u64) -> Result<u32, Fault> {
            self.0.get(addr as usize / 4).copied().ok_or(Fault { addr, access: Access::Execute })
        }
    }

    const NOP: u32 = 0xd503_201f;
    const BRK: u32 = 0xd420_0000;
    fn movz(rd: u32, v: u32) -> u32 {
        0xd280_0000 | v << 5 | rd
    }

    #[test]
    fn loops_calls_and_conditional_branches() {
        let mut m = Code(vec![
            movz(0, 5),
            movz(1, 0),
            0x9400_0005, // bl +20 (index 7)
            0xf100_0400, // subs x0, x0, #1
            0x54ff_ffc1, // b.ne -8 (index 2)
            0x3600_0041, // tbz w1, #0, +8 (index 7): x1 is odd, so not taken
            BRK,
            0x9100_0421, // add x1, x1, #1
            0xd65f_03c0, // ret
        ]);
        let mut c = Cpu::default();
        assert_eq!(c.run(&mut m, &mut BlockCache::default(), 1000), Exit::Break(0));
        assert_eq!((c.s.x[0], c.s.x[1], c.s.pc), (0, 5, 24));
    }

    #[test]
    fn changed_code_runs_only_after_ic_ivau() {
        // A 64-byte line of code at 64, called with x1 = its address.
        let mut code = vec![NOP; 32];
        code[..3].copy_from_slice(&[0xd50b_7521, NOP, BRK]); // ic ivau, x1
        code[18] = movz(0, 1);
        code[19] = BRK;
        let mut m = Code(code);
        let (mut c, mut cache) = (Cpu::default(), BlockCache::default());
        c.s.x[1] = 80;
        let mut call = |m: &mut Code, at: u64| {
            c.s.pc = at;
            assert_eq!(c.run(m, &mut cache, 1000), Exit::Break(0));
            c.s.x[0]
        };
        assert_eq!(call(&mut m, 64), 1);
        m.0[18] = movz(0, 2);
        assert_eq!(call(&mut m, 64), 1, "still cached");
        call(&mut m, 0);
        assert_eq!(call(&mut m, 64), 2);
    }

    #[test]
    fn faults_and_bad_code_leave_pc_in_place() {
        let mut m = Code(vec![NOP, 0xf940_0420, 0]); // ldr x0, [x1, #8]
        let (mut c, mut cache) = (Cpu::default(), BlockCache::default());
        let want = Fault { addr: 8, access: Access::Read };
        assert_eq!(c.run(&mut m, &mut cache, 100), Exit::Fault(want));
        assert_eq!(c.s.pc, 4);
        c.s.pc = 8;
        assert_eq!(c.run(&mut m, &mut cache, 100), Exit::Undefined(0));
        assert_eq!(c.s.pc, 8);
        c.s.pc = 2;
        assert!(matches!(c.run(&mut m, &mut cache, 100), Exit::Fault(Fault { addr: 2, .. })));
    }
}
