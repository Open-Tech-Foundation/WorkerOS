//! Instruction decoder.
//!
//! Integer, branch and load/store instructions decode fully. Floating-point and
//! SIMD instructions keep their raw word and are decoded when executed: they are
//! rarer, and their fields are regular enough to read directly.

/// Address computation for a load or store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Addr {
    /// `[Xn, #imm]`
    Offset(i64),
    /// `[Xn, #imm]!`
    Pre(i64),
    /// `[Xn], #imm`
    Post(i64),
    /// `[Xn, Rm, extend #shift]`
    Reg { rm: u8, ext: u8, shift: u8 },
    /// PC-relative literal
    Literal(i64),
}

/// What a single-register load or store moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Store,
    Load,
    /// Load and sign-extend to 64 bits.
    LoadS64,
    /// Load and sign-extend to 32 bits.
    LoadS32,
    StoreV,
    LoadV,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogicOp {
    And,
    Orr,
    Eor,
    Ands,
}

/// System registers visible to user mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SysReg {
    Nzcv,
    Fpcr,
    Fpsr,
    Tpidr,
    TpidrRo,
    Ctr,
    Dczid,
    CntFrq,
    CntVct,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Undefined(u32),
    Nop,
    // data processing, immediate
    Adr { rd: u8, imm: i64, page: bool },
    AddImm { sf: bool, sub: bool, s: bool, rd: u8, rn: u8, imm: u64 },
    LogicImm { sf: bool, op: LogicOp, rd: u8, rn: u8, imm: u64 },
    MovN { sf: bool, rd: u8, imm: u64 },
    MovZ { rd: u8, imm: u64 },
    MovK { sf: bool, rd: u8, imm: u64, shift: u8 },
    /// opc: 0 signed, 1 insert, 2 unsigned
    Bitfield { sf: bool, opc: u8, rd: u8, rn: u8, immr: u8, imms: u8 },
    Extr { sf: bool, rd: u8, rn: u8, rm: u8, lsb: u8 },
    // data processing, register
    LogicReg { sf: bool, op: LogicOp, not: bool, rd: u8, rn: u8, rm: u8, sh: u8, amt: u8 },
    AddReg { sf: bool, sub: bool, s: bool, rd: u8, rn: u8, rm: u8, sh: u8, amt: u8 },
    AddExt { sf: bool, sub: bool, s: bool, rd: u8, rn: u8, rm: u8, ext: u8, amt: u8 },
    Adc { sf: bool, sub: bool, s: bool, rd: u8, rn: u8, rm: u8 },
    /// `rm` is a register, or the value itself when `imm`.
    Ccmp { sf: bool, sub: bool, imm: bool, rn: u8, rm: u8, cond: u8, nzcv: u8 },
    Csel { sf: bool, inv: bool, inc: bool, rd: u8, rn: u8, rm: u8, cond: u8 },
    Unary { sf: bool, op: u8, rd: u8, rn: u8 },
    Div { sf: bool, signed: bool, rd: u8, rn: u8, rm: u8 },
    ShiftV { sf: bool, sh: u8, rd: u8, rn: u8, rm: u8 },
    Madd { sf: bool, sub: bool, rd: u8, rn: u8, rm: u8, ra: u8 },
    MaddL { signed: bool, sub: bool, rd: u8, rn: u8, rm: u8, ra: u8 },
    MulH { signed: bool, rd: u8, rn: u8, rm: u8 },
    // branches and system
    B { off: i64, link: bool },
    BCond { off: i64, cond: u8 },
    Cbz { sf: bool, nz: bool, rt: u8, off: i64 },
    Tbz { nz: bool, rt: u8, bit: u8, off: i64 },
    Br { rn: u8, link: bool },
    Svc,
    Brk(u16),
    Clrex,
    Fence,
    Mrs { rt: u8, reg: SysReg },
    Msr { rt: u8, reg: SysReg },
    /// Zero a 64-byte block.
    DcZva { rt: u8 },
    /// Discard cached code for this address.
    IcIvau { rt: u8 },
    // loads and stores
    Mem { kind: Kind, size: u8, rt: u8, rn: u8, addr: Addr },
    /// `size` is log2 of each register's bytes.
    Pair { load: bool, vec: bool, signed: bool, size: u8, rt: u8, rt2: u8, rn: u8, addr: Addr },
    /// Load-acquire or store-release.
    Ordered { load: bool, size: u8, rt: u8, rn: u8 },
    LoadEx { size: u8, pair: bool, rt: u8, rt2: u8, rn: u8 },
    StoreEx { size: u8, pair: bool, rs: u8, rt: u8, rt2: u8, rn: u8 },
    /// SIMD multiple-structure or single-structure load/store.
    MemSimd(u32),
    // floating point and SIMD
    Fp(u32),
    Simd(u32),
}

impl Op {
    /// Whether a cached block must end after this instruction.
    pub fn ends_block(&self) -> bool {
        use Op::*;
        matches!(
            self,
            B { .. } | BCond { .. } | Cbz { .. } | Tbz { .. } | Br { .. } | Svc | Brk(_) | Undefined(_)
                | IcIvau { .. } | Fence
        )
    }
}

#[inline(always)]
pub(crate) fn bits(i: u32, lo: u32, n: u32) -> u32 {
    (i >> lo) & ((1 << n) - 1)
}
#[inline(always)]
pub(crate) fn bit(i: u32, n: u32) -> bool {
    i >> n & 1 == 1
}
pub(crate) fn sext(v: u64, bits: u32) -> i64 {
    ((v << (64 - bits)) as i64) >> (64 - bits)
}
fn r(i: u32, lo: u32) -> u8 {
    bits(i, lo, 5) as u8
}

/// Decode a logical (bitmask) immediate.
fn bitmask(n: u32, immr: u32, imms: u32, sf: bool) -> Option<u64> {
    let combined = (n << 6) | (!imms & 0x3f);
    if combined == 0 {
        return None;
    }
    let len = 31 - combined.leading_zeros();
    if len == 0 || (!sf && n == 1) {
        return None;
    }
    let (size, levels) = (1u32 << len, (1u32 << len) - 1);
    let (s, r) = (imms & levels, immr & levels);
    if s == levels {
        return None;
    }
    let ones = (1u64 << (s + 1)) - 1;
    let mask = if size == 64 { u64::MAX } else { (1 << size) - 1 };
    let mut e = if r == 0 { ones } else { ((ones >> r) | (ones << (size - r))) & mask };
    let mut w = size;
    while w < 64 {
        e |= e << w;
        w *= 2;
    }
    Some(if sf { e } else { e & 0xffff_ffff })
}

pub fn decode(i: u32) -> Op {
    let op = match bits(i, 25, 4) {
        0b1000 | 0b1001 => imm(i),
        0b1010 | 0b1011 => branch(i),
        0b0100 | 0b0110 | 0b1100 | 0b1110 => mem(i),
        0b0101 | 0b1101 => reg(i),
        0b0111 | 0b1111 => Some(if bit(i, 28) && !bit(i, 30) { Op::Fp(i) } else { Op::Simd(i) }),
        _ => None,
    };
    op.unwrap_or(Op::Undefined(i))
}

fn imm(i: u32) -> Option<Op> {
    let sf = bit(i, 31);
    let (rd, rn) = (r(i, 0), r(i, 5));
    let opc = bits(i, 29, 2);
    Some(match bits(i, 23, 3) {
        0 | 1 => {
            let v = sext(((bits(i, 5, 19) << 2) | bits(i, 29, 2)) as u64, 21);
            Op::Adr { rd, imm: if sf { v << 12 } else { v }, page: sf }
        }
        2 => {
            let v = bits(i, 10, 12) as u64;
            let imm = if bit(i, 22) { v << 12 } else { v };
            Op::AddImm { sf, sub: bit(i, 30), s: bit(i, 29), rd, rn, imm }
        }
        4 => Op::LogicImm {
            sf,
            op: logic(opc),
            rd,
            rn,
            imm: bitmask(bits(i, 22, 1), bits(i, 16, 6), bits(i, 10, 6), sf)?,
        },
        5 => {
            let hw = bits(i, 21, 2);
            if !sf && hw > 1 {
                return None;
            }
            let (v, shift) = (bits(i, 5, 16) as u64, hw * 16);
            match opc {
                0 => Op::MovN { sf, rd, imm: v << shift },
                2 => Op::MovZ { rd, imm: v << shift },
                3 => Op::MovK { sf, rd, imm: v, shift: shift as u8 },
                _ => return None,
            }
        }
        6 => {
            let (immr, imms) = (bits(i, 16, 6) as u8, bits(i, 10, 6) as u8);
            if opc == 3 || bit(i, 22) != sf || (!sf && (immr > 31 || imms > 31)) {
                return None;
            }
            Op::Bitfield { sf, opc: opc as u8, rd, rn, immr, imms }
        }
        7 => {
            let lsb = bits(i, 10, 6) as u8;
            if opc != 0 || bit(i, 21) || bit(i, 22) != sf || (!sf && lsb > 31) {
                return None;
            }
            Op::Extr { sf, rd, rn, rm: r(i, 16), lsb }
        }
        _ => return None,
    })
}

fn logic(opc: u32) -> LogicOp {
    [LogicOp::And, LogicOp::Orr, LogicOp::Eor, LogicOp::Ands][opc as usize]
}

fn branch(i: u32) -> Option<Op> {
    let rt = r(i, 0);
    let off19 = sext(bits(i, 5, 19) as u64, 19) * 4;
    Some(match bits(i, 29, 3) {
        0 | 4 => Op::B { off: sext(bits(i, 0, 26) as u64, 26) * 4, link: bit(i, 31) },
        1 | 5 if !bit(i, 25) => Op::Cbz { sf: bit(i, 31), nz: bit(i, 24), rt, off: off19 },
        1 | 5 => Op::Tbz {
            nz: bit(i, 24),
            rt,
            bit: (bits(i, 31, 1) << 5 | bits(i, 19, 5)) as u8,
            off: sext(bits(i, 5, 14) as u64, 14) * 4,
        },
        2 if bits(i, 24, 2) == 0 && !bit(i, 4) => Op::BCond { off: off19, cond: bits(i, 0, 4) as u8 },
        6 if bits(i, 24, 2) == 0 => match (bits(i, 21, 3), bits(i, 0, 5)) {
            (0, 1) => Op::Svc,
            (1, 0) => Op::Brk(bits(i, 5, 16) as u16),
            _ => return None,
        },
        6 if bits(i, 22, 4) == 4 => return system(i),
        6 if bit(i, 25) => {
            if bits(i, 10, 11) != 0b11111_000000 || rt != 0 {
                return None;
            }
            match bits(i, 21, 4) {
                0 | 2 => Op::Br { rn: r(i, 5), link: false },
                1 => Op::Br { rn: r(i, 5), link: true },
                _ => return None,
            }
        }
        _ => return None,
    })
}

fn system(i: u32) -> Option<Op> {
    let rt = r(i, 0);
    // op0:op1:CRn:CRm:op2
    let key = bits(i, 5, 16);
    let sys = |op0: u32, op1: u32, crn: u32, crm: u32, op2: u32| {
        op0 << 14 | op1 << 11 | crn << 7 | crm << 3 | op2
    };
    let load = bit(i, 21);
    if bits(i, 19, 2) == 0 {
        if load || bits(i, 16, 3) != 3 || rt != 31 {
            return None;
        }
        return Some(match (bits(i, 12, 4), bits(i, 5, 3)) {
            (2, _) => Op::Nop, // hints, including YIELD and pointer-auth hints
            (3, 2) => Op::Clrex,
            (3, 4..=6) => Op::Fence,
            _ => return None,
        });
    }
    if bits(i, 19, 2) == 1 {
        return Some(match key {
            k if k == sys(1, 3, 7, 4, 1) => Op::DcZva { rt },
            k if k == sys(1, 3, 7, 5, 1) => Op::IcIvau { rt },
            // DC CVAC, CVAU, CIVAC: guest memory is always coherent.
            k if [10, 11, 14].iter().any(|&m| k == sys(1, 3, 7, m, 1)) => Op::Nop,
            _ => return None,
        });
    }
    let reg = match key {
        k if k == sys(3, 3, 4, 2, 0) => SysReg::Nzcv,
        k if k == sys(3, 3, 4, 4, 0) => SysReg::Fpcr,
        k if k == sys(3, 3, 4, 4, 1) => SysReg::Fpsr,
        k if k == sys(3, 3, 13, 0, 2) => SysReg::Tpidr,
        k if k == sys(3, 3, 13, 0, 3) => SysReg::TpidrRo,
        k if k == sys(3, 3, 0, 0, 1) => SysReg::Ctr,
        k if k == sys(3, 3, 0, 0, 7) => SysReg::Dczid,
        k if k == sys(3, 3, 14, 0, 0) => SysReg::CntFrq,
        k if k == sys(3, 3, 14, 0, 2) => SysReg::CntVct,
        _ => return None,
    };
    if load {
        Some(Op::Mrs { rt, reg })
    } else if matches!(reg, SysReg::Nzcv | SysReg::Fpcr | SysReg::Fpsr | SysReg::Tpidr) {
        Some(Op::Msr { rt, reg })
    } else {
        None
    }
}

fn reg(i: u32) -> Option<Op> {
    let sf = bit(i, 31);
    let (sub, s) = (bit(i, 30), bit(i, 29));
    let (rd, rn, rm) = (r(i, 0), r(i, 5), r(i, 16));
    let (sh, amt) = (bits(i, 22, 2) as u8, bits(i, 10, 6) as u8);
    let cond = bits(i, 12, 4) as u8;
    if !bit(i, 28) {
        if !bit(i, 24) {
            if !sf && amt > 31 {
                return None;
            }
            return Some(Op::LogicReg { sf, op: logic(bits(i, 29, 2)), not: bit(i, 21), rd, rn, rm, sh, amt });
        }
        if !bit(i, 21) {
            if sh == 3 || (!sf && amt > 31) {
                return None;
            }
            return Some(Op::AddReg { sf, sub, s, rd, rn, rm, sh, amt });
        }
        let amt = bits(i, 10, 3) as u8;
        if sh != 0 || amt > 4 {
            return None;
        }
        return Some(Op::AddExt { sf, sub, s, rd, rn, rm, ext: bits(i, 13, 3) as u8, amt });
    }
    if bit(i, 24) {
        let ra = r(i, 10);
        let o0 = bit(i, 15);
        if bits(i, 29, 2) != 0 {
            return None;
        }
        return Some(match (bits(i, 21, 3), sf) {
            (0, _) => Op::Madd { sf, sub: o0, rd, rn, rm, ra },
            (1, true) => Op::MaddL { signed: true, sub: o0, rd, rn, rm, ra },
            (5, true) => Op::MaddL { signed: false, sub: o0, rd, rn, rm, ra },
            (2, true) if !o0 && ra == 31 => Op::MulH { signed: true, rd, rn, rm },
            (6, true) if !o0 && ra == 31 => Op::MulH { signed: false, rd, rn, rm },
            _ => return None,
        });
    }
    Some(match bits(i, 21, 3) {
        0 if bits(i, 10, 6) == 0 => Op::Adc { sf, sub, s, rd, rn, rm },
        2 if s && !bit(i, 10) && !bit(i, 4) => {
            Op::Ccmp { sf, sub, imm: bit(i, 11), rn, rm, cond, nzcv: bits(i, 0, 4) as u8 }
        }
        4 if !s && !bit(i, 11) => Op::Csel { sf, inv: sub, inc: bit(i, 10), rd, rn, rm, cond },
        6 if !s && sub => {
            let op = bits(i, 10, 6) as u8;
            if rm != 0 || op > 5 || (op == 3 && !sf) {
                return None;
            }
            Op::Unary { sf, op, rd, rn }
        }
        6 if !s => match bits(i, 10, 6) {
            2 => Op::Div { sf, signed: false, rd, rn, rm },
            3 => Op::Div { sf, signed: true, rd, rn, rm },
            v @ 8..=11 => Op::ShiftV { sf, sh: (v - 8) as u8, rd, rn, rm },
            _ => return None,
        },
        _ => return None,
    })
}

fn mem(i: u32) -> Option<Op> {
    let vec = bit(i, 26);
    let size = bits(i, 30, 2) as u8;
    let (rt, rn, rt2) = (r(i, 0), r(i, 5), r(i, 10));
    Some(match bits(i, 28, 2) {
        0 if vec => {
            if bit(i, 31) {
                return None;
            }
            Op::MemSimd(i)
        }
        0 => {
            if bit(i, 24) {
                return None;
            }
            let (o2, load, o1, rs) = (bit(i, 23), bit(i, 22), bit(i, 21), r(i, 16));
            match (o2, o1) {
                // o0 (acquire/release) needs no distinction: every exclusive is ordered.
                (false, true) if size < 2 => return None,
                (false, pair) if load => Op::LoadEx { size, pair, rt, rt2, rn },
                (false, pair) => Op::StoreEx { size, pair, rs, rt, rt2, rn },
                (true, false) if bit(i, 15) && rt2 == 31 => Op::Ordered { load, size, rt, rn },
                _ => return None,
            }
        }
        1 => {
            if bit(i, 24) {
                return None;
            }
            let addr = Addr::Literal(sext(bits(i, 5, 19) as u64, 19) * 4);
            let (kind, size) = match (vec, size) {
                (false, 0) => (Kind::Load, 2),
                (false, 1) => (Kind::Load, 3),
                (false, 2) => (Kind::LoadS64, 2),
                (false, _) => return Some(Op::Nop), // PRFM
                (true, 3) => return None,
                (true, s) => (Kind::LoadV, s + 2),
            };
            Op::Mem { kind, size, rt, rn, addr }
        }
        2 => {
            let load = bit(i, 22);
            let mode = bits(i, 23, 2);
            let (size, signed) = match (vec, size) {
                (_, 3) => return None,
                (true, s) => (s + 2, false),
                (false, 1) if load && mode != 0 => (2, true),
                (false, 1) => return None,
                (false, s) => (2 + (s >> 1), false),
            };
            let off = sext(bits(i, 15, 7) as u64, 7) << size;
            let addr = match mode {
                1 => Addr::Post(off),
                3 => Addr::Pre(off),
                _ => Addr::Offset(off),
            };
            Op::Pair { load, vec, signed, size, rt, rt2, rn, addr }
        }
        _ => {
            let opc = bits(i, 22, 2);
            let (kind, size) = if vec {
                match (opc, size) {
                    (0, s) => (Kind::StoreV, s),
                    (1, s) => (Kind::LoadV, s),
                    (2, 0) => (Kind::StoreV, 4),
                    (3, 0) => (Kind::LoadV, 4),
                    _ => return None,
                }
            } else {
                match (opc, size) {
                    (0, s) => (Kind::Store, s),
                    (1, s) => (Kind::Load, s),
                    (2, 3) => {
                        // PRFM: not available with write-back or unprivileged forms.
                        let form = bits(i, 10, 2);
                        let ok = bit(i, 24) || (!bit(i, 21) && form == 0) || (bit(i, 21) && form == 2 && bit(i, 14));
                        return ok.then_some(Op::Nop);
                    }
                    (2, s) => (Kind::LoadS64, s),
                    (3, s) if s < 2 => (Kind::LoadS32, s),
                    _ => return None,
                }
            };
            let imm9 = sext(bits(i, 12, 9) as u64, 9);
            let addr = if bit(i, 24) {
                Addr::Offset((bits(i, 10, 12) as i64) << size)
            } else if bit(i, 21) {
                let ext = bits(i, 13, 3) as u8;
                if bits(i, 10, 2) != 2 || ext & 2 == 0 {
                    return None;
                }
                Addr::Reg { rm: r(i, 16), ext, shift: if bit(i, 12) { size } else { 0 } }
            } else {
                match bits(i, 10, 2) {
                    0 => Addr::Offset(imm9),
                    1 => Addr::Post(imm9),
                    2 if vec => return None,
                    2 => Addr::Offset(imm9), // LDTR/STTR: same as unprivileged access
                    _ => Addr::Pre(imm9),
                }
            };
            Op::Mem { kind, size, rt, rn, addr }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitmask_immediates() {
        assert_eq!(bitmask(1, 0, 0, true), Some(1));
        assert_eq!(bitmask(0, 0, 0b111100, true), Some(0x5555_5555_5555_5555));
        assert_eq!(bitmask(0, 0, 7, false), Some(0xff));
        assert_eq!(bitmask(1, 0, 63, true), None, "all ones is not encodable");
    }

    #[test]
    fn known_words() {
        assert_eq!(decode(0xd503_201f), Op::Nop);
        assert_eq!(decode(0xd400_0001), Op::Svc);
        assert_eq!(decode(0xd65f_03c0), Op::Br { rn: 30, link: false });
        assert_eq!(decode(0), Op::Undefined(0));
        assert_eq!(
            decode(0xa9bf_7bfd), // stp x29, x30, [sp, #-16]!
            Op::Pair { load: false, vec: false, signed: false, size: 3, rt: 29, rt2: 30, rn: 31, addr: Addr::Pre(-16) }
        );
    }
}
