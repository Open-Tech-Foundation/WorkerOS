//! Loads and stores.

use crate::decode::{bit, bits, Addr, Kind, Op};
use crate::exec::{extend, Cpu, Step, Stop};
use crate::{Fault, Mem};

fn load<M: Mem>(m: &mut M, size: u8, a: u64) -> Result<u128, Fault> {
    Ok(match size {
        0 => m.load::<1>(a)?[0] as u128,
        1 => u16::from_le_bytes(m.load(a)?) as u128,
        2 => u32::from_le_bytes(m.load(a)?) as u128,
        3 => u64::from_le_bytes(m.load(a)?) as u128,
        _ => u128::from_le_bytes(m.load(a)?),
    })
}
fn store<M: Mem>(m: &mut M, size: u8, a: u64, v: u128) -> Result<(), Fault> {
    match size {
        0 => m.store(a, [v as u8]),
        1 => m.store(a, (v as u16).to_le_bytes()),
        2 => m.store(a, (v as u32).to_le_bytes()),
        3 => m.store(a, (v as u64).to_le_bytes()),
        _ => m.store(a, v.to_le_bytes()),
    }
}
fn cas<M: Mem>(m: &mut M, bytes: u8, a: u64, old: [u8; 16], new: u128) -> Result<bool, Fault> {
    let new = new.to_le_bytes();
    fn cut<const N: usize>(b: [u8; 16]) -> [u8; N] {
        b[..N].try_into().unwrap()
    }
    match bytes {
        1 => m.cas::<1>(a, cut(old), cut(new)),
        2 => m.cas::<2>(a, cut(old), cut(new)),
        4 => m.cas::<4>(a, cut(old), cut(new)),
        8 => m.cas::<8>(a, cut(old), cut(new)),
        _ => m.cas::<16>(a, old, new),
    }
}

impl Cpu {
    /// The access address and, for pre/post-index forms, the new base.
    fn address(&self, rn: u8, addr: Addr, pc: u64) -> (u64, Option<u64>) {
        let base = self.s.get_sp(rn);
        match addr {
            Addr::Offset(o) => (base.wrapping_add(o as u64), None),
            Addr::Pre(o) => {
                let a = base.wrapping_add(o as u64);
                (a, Some(a))
            }
            Addr::Post(o) => (base, Some(base.wrapping_add(o as u64))),
            Addr::Reg { rm, ext, shift } => (base.wrapping_add(extend(self.s.get(rm), ext, shift)), None),
            Addr::Literal(o) => (pc.wrapping_add(o as u64), None),
        }
    }

    pub(crate) fn memory<M: Mem>(&mut self, m: &mut M, op: &Op, pc: u64) -> Step {
        match *op {
            Op::Mem { kind, size, rt, rn, addr } => {
                let (a, base) = self.address(rn, addr, pc);
                let value = match kind {
                    Kind::Store => {
                        store(m, size, a, self.s.get(rt) as u128)?;
                        None
                    }
                    Kind::StoreV => {
                        store(m, size, a, self.s.v[rt as usize])?;
                        None
                    }
                    _ => Some(load(m, size, a)?),
                };
                if let Some(b) = base {
                    self.s.set_sp(rn, b);
                }
                if let Some(v) = value {
                    let up = 64 - (8u32 << size.min(3));
                    match kind {
                        Kind::LoadV => self.s.v[rt as usize] = v,
                        Kind::LoadS64 => self.s.set(rt, (((v as u64) << up) as i64 >> up) as u64),
                        Kind::LoadS32 => self.s.set(rt, (((v as u64) << up) as i64 >> up) as u32 as u64),
                        _ => self.s.set(rt, v as u64),
                    }
                }
            }
            Op::Pair { load: is_load, vec, signed, size, rt, rt2, rn, addr } => {
                let (a, base) = self.address(rn, addr, pc);
                let b = a.wrapping_add(1 << size);
                if is_load {
                    // Both loads happen before any register changes, so a fault
                    // leaves the instruction restartable.
                    let (v1, v2) = (load(m, size, a)?, load(m, size, b)?);
                    if let Some(nb) = base {
                        self.s.set_sp(rn, nb);
                    }
                    if vec {
                        self.s.v[rt as usize] = v1;
                        self.s.v[rt2 as usize] = v2;
                    } else {
                        let f = |v: u128| if signed { v as u32 as i32 as u64 } else { v as u64 };
                        self.s.set(rt, f(v1));
                        self.s.set(rt2, f(v2));
                    }
                } else {
                    let (v1, v2) = if vec {
                        (self.s.v[rt as usize], self.s.v[rt2 as usize])
                    } else {
                        (self.s.get(rt) as u128, self.s.get(rt2) as u128)
                    };
                    store(m, size, a, v1)?;
                    store(m, size, b, v2)?;
                    if let Some(nb) = base {
                        self.s.set_sp(rn, nb);
                    }
                }
            }
            Op::Ordered { load: is_load, size, rt, rn } => {
                let a = self.s.get_sp(rn);
                if is_load {
                    let v = load(m, size, a)?;
                    self.s.set(rt, v as u64);
                } else {
                    store(m, size, a, self.s.get(rt) as u128)?;
                }
            }
            Op::LoadEx { size, pair, rt, rt2, rn } => {
                let a = self.s.get_sp(rn);
                let v = load(m, size + pair as u8, a)?;
                self.exclusive = Some((a, 1 << (size + pair as u8), v.to_le_bytes()));
                if pair {
                    let half = 8u32 << size;
                    let low = if size == 2 { v as u32 as u64 } else { v as u64 };
                    self.s.set(rt, low);
                    self.s.set(rt2, (v >> half) as u64);
                } else {
                    self.s.set(rt, v as u64);
                }
            }
            Op::StoreEx { size, pair, rs, rt, rt2, rn } => {
                let a = self.s.get_sp(rn);
                let bytes = 1u8 << (size + pair as u8);
                let v = match (pair, size) {
                    (false, _) => self.s.get(rt) as u128,
                    (true, 2) => (self.s.get(rt) as u32 as u64 | self.s.get(rt2) << 32) as u128,
                    (true, _) => self.s.get(rt) as u128 | (self.s.get(rt2) as u128) << 64,
                };
                let ok = match self.exclusive {
                    Some((ea, en, old)) if ea == a && en == bytes => cas(m, bytes, a, old, v)?,
                    _ => false,
                };
                self.exclusive = None;
                self.s.set(rs, !ok as u64);
            }
            Op::DcZva { rt } => {
                let a = self.s.get(rt) & !63;
                m.store(a, [0u8; 64])?;
            }
            Op::MemSimd(i) => return self.mem_simd(m, i),
            _ => return Err(Stop::Undefined),
        }
        Ok(())
    }

    fn mem_simd<M: Mem>(&mut self, m: &mut M, i: u32) -> Step {
        let (q, post, is_load) = (bit(i, 30), bit(i, 23), bit(i, 22));
        let (rt, rn, rm) = (bits(i, 0, 5) as usize, bits(i, 5, 5) as u8, bits(i, 16, 5) as u8);
        let size = bits(i, 10, 2) as u8;
        if !post && rm != 0 {
            return Err(Stop::Undefined);
        }
        let base = self.s.get_sp(rn);
        let mut a = base;
        if !bit(i, 24) {
            // LD1–LD4, ST1–ST4: whole registers.
            if bit(i, 21) {
                return Err(Stop::Undefined);
            }
            let (regs, structs) = match bits(i, 12, 4) {
                0 => (4, 4),
                2 => (4, 1),
                4 => (3, 3),
                6 => (3, 1),
                7 => (1, 1),
                8 => (2, 2),
                10 => (2, 1),
                _ => return Err(Stop::Undefined),
            };
            if size == 3 && !q && structs != 1 {
                return Err(Stop::Undefined);
            }
            let lanes = (if q { 16 } else { 8 }) >> size;
            let esize = 8u32 << size;
            let emask = (1u128 << esize) - 1;
            let mut out = [0u128; 4];
            for rep in 0..regs / structs {
                for e in 0..lanes {
                    for k in 0..structs {
                        let j = rep + k;
                        if is_load {
                            out[j] |= load(m, size, a)? << (e * esize);
                        } else {
                            store(m, size, a, self.s.v[(rt + j) % 32] >> (e * esize) & emask)?;
                        }
                        a = a.wrapping_add(1 << size);
                    }
                }
            }
            if is_load {
                for (j, v) in out.iter().enumerate().take(regs) {
                    self.s.v[(rt + j) % 32] = *v;
                }
            }
        } else {
            // One lane of each register, or replicate to all lanes.
            let (r, opcode, s) = (bits(i, 21, 1), bits(i, 13, 3), bits(i, 12, 1));
            let regs = ((opcode & 1) << 1 | r) as usize + 1;
            let mut scale = (opcode >> 1) as u8;
            let mut lane = (q as u32) << 3 | s << 2 | size as u32;
            let replicate = scale == 3;
            match scale {
                0 => {}
                1 if size & 1 == 0 => lane >>= 1,
                2 if size == 0 => lane >>= 2,
                2 if size == 1 && s == 0 => {
                    lane >>= 3;
                    scale = 3;
                }
                3 if is_load && s == 0 => scale = size,
                _ => return Err(Stop::Undefined),
            }
            let esize = 8u32 << scale;
            let emask = (1u128 << esize) - 1;
            let mut out = [0u128; 4];
            for (j, slot) in out.iter_mut().enumerate().take(regs) {
                let v = self.s.v[(rt + j) % 32];
                if is_load {
                    let x = load(m, scale, a)?;
                    *slot = if replicate {
                        let lanes = (if q { 16 } else { 8 }) >> scale;
                        (0..lanes).fold(0, |acc, e| acc | x << (e * esize))
                    } else {
                        v & !(emask << (lane * esize)) | x << (lane * esize)
                    };
                } else {
                    store(m, scale, a, v >> (lane * esize) & emask)?;
                }
                a = a.wrapping_add(1 << scale);
            }
            if is_load {
                for (j, v) in out.iter().enumerate().take(regs) {
                    self.s.v[(rt + j) % 32] = *v;
                }
            }
        }
        if post {
            let step = if rm == 31 { a.wrapping_sub(base) } else { self.s.get(rm) };
            self.s.set_sp(rn, base.wrapping_add(step));
        }
        Ok(())
    }
}
