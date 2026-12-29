//! Scalar floating point and Advanced SIMD.
//!
//! Scalar SIMD forms run the vector code with one lane. Every result is built as
//! a fresh 128-bit value, so bits above the written lanes are zero, as required.

use crate::decode::{bit, bits};
use crate::exec::{Cpu, Step, Stop};
use crate::fp::{self, Round};

/// Call a generic `fp` function for `f64` or `f32`.
macro_rules! fp {
    ($d:expr, $f:ident($($a:expr),*)) => {
        if $d { fp::$f::<f64>($($a),*) } else { fp::$f::<f32>($($a),*) }
    };
}

fn ones(n: u32) -> u64 {
    if n >= 64 { u64::MAX } else { (1 << n) - 1 }
}
/// Lane `e` of `v`, where lanes are `8 << size` bits.
fn lane(v: u128, size: u32, e: u32) -> u64 {
    (v >> (e * (8 << size))) as u64 & ones(8 << size)
}
fn sx(v: u64, size: u32) -> i64 {
    let up = 64 - (8 << size);
    ((v << up) as i64) >> up
}
/// A lane value widened as signed or unsigned.
fn val(v: u64, size: u32, unsigned: bool) -> i128 {
    if unsigned { v as i128 } else { sx(v, size) as i128 }
}
/// Build a vector from `n` lanes. Values are truncated to the lane size.
fn build(n: u32, size: u32, mut f: impl FnMut(u32) -> u64) -> u128 {
    (0..n).fold(0, |acc, e| acc | ((f(e) & ones(8 << size)) as u128) << (e * (8 << size)))
}
/// Clamp to a `8 << size` bit integer; also says whether it changed.
fn sat(v: i128, size: u32, unsigned: bool) -> (u64, bool) {
    let b = 8 << size;
    let (lo, hi) = if unsigned { (0, (1i128 << b) - 1) } else { (-(1i128 << (b - 1)), (1i128 << (b - 1)) - 1) };
    let c = v.clamp(lo, hi);
    (c as u64 & ones(b), c != v)
}
fn all(b: bool) -> u64 {
    if b { u64::MAX } else { 0 }
}
fn pmul(a: u64, b: u64) -> u64 {
    (0..8).fold(0, |r, k| if b >> k & 1 == 1 { r ^ a << k } else { r })
}
/// Right shift with optional rounding. `n` may exceed the width.
fn shr(v: i128, n: u32, round: bool) -> i128 {
    let n = n.min(100);
    if n == 0 {
        v
    } else if round {
        (v + (1 << (n - 1))) >> n
    } else {
        v >> n
    }
}
/// Saturating left shift by less than 128.
fn shl_sat(v: i128, n: u32, size: u32, unsigned: bool) -> (u64, bool) {
    let wide = if v != 0 && n >= 8 << size { if v < 0 { i128::MIN } else { i128::MAX } } else { v << n.min(63) };
    sat(wide, size, unsigned)
}
/// Shift by a signed register amount, as in `SSHL` and its variants.
fn shift_reg(a: u64, b: u64, size: u32, unsigned: bool, round: bool, saturate: bool) -> (u64, bool) {
    let (v, s) = (val(a, size, unsigned), b as i8 as i32);
    if s < 0 {
        (shr(v, s.unsigned_abs(), round) as u64, false)
    } else if saturate {
        shl_sat(v, s as u32, size, unsigned)
    } else {
        ((v << s) as u64, false)
    }
}
fn sqdmulh(a: u64, b: u64, size: u32, round: bool) -> (u64, bool) {
    let p = 2 * sx(a, size) as i128 * sx(b, size) as i128;
    let r = if round { 1i128 << ((8 << size) - 1) } else { 0 };
    sat((p + r) >> (8 << size), size, false)
}

type Value = Result<u128, Stop>;
const UNDEF: Value = Err(Stop::Undefined);

/// Fields shared by the SIMD groups.
struct F {
    i: u32,
    q: bool,
    u: bool,
    scalar: bool,
    size: u32,
    n: u128,
    m: u128,
    d: u128,
}
impl F {
    fn lanes(&self, size: u32) -> u32 {
        if self.scalar { 1 } else { (if self.q { 16 } else { 8 }) >> size }
    }
    /// The half of a source that long and wide forms read.
    fn part(&self, v: u128) -> u128 {
        if self.q && !self.scalar { v >> 64 } else { v }
    }
    /// Place a narrowed 64-bit result: the "2" forms write the upper half.
    fn narrow(&self, r: u128) -> u128 {
        if self.q && !self.scalar { self.d as u64 as u128 | r << 64 } else { r }
    }
    /// Lanes consumed by long, wide and narrow forms.
    fn half(&self) -> u32 {
        if self.scalar { 1 } else { 8 >> self.size }
    }
}

impl Cpu {
    fn sat_result(&mut self, r: (u64, bool)) -> u64 {
        self.saturated(r.1);
        r.0
    }

    // ---- scalar floating point ----

    pub(crate) fn fp(&mut self, i: u32) -> Step {
        let ty = bits(i, 22, 2);
        let (rd, rn, rm) = (bits(i, 0, 5) as usize, bits(i, 5, 5) as usize, bits(i, 16, 5) as usize);
        if bit(i, 29) {
            return Err(Stop::Undefined);
        }
        let dbl = ty == 1;
        let sf = bit(i, 31);
        let w = if dbl { 64 } else { 32 };
        let read = |c: &Cpu, r: usize| c.s.v[r] as u64 & ones(w);
        let (a, b) = (read(self, rn), read(self, rm));

        if bit(i, 24) {
            if ty > 1 || sf {
                return Err(Stop::Undefined);
            }
            let (o1, o0) = (bit(i, 21), bit(i, 15));
            let mut c = read(self, bits(i, 10, 5) as usize);
            let mut n = a;
            if o1 {
                c = fp!(dbl, neg(c));
            }
            if o1 != o0 {
                n = fp!(dbl, neg(n));
            }
            self.s.v[rd] = fp!(dbl, muladd(c, n, b)) as u128;
            return Ok(());
        }

        let (rmode, opcode) = (bits(i, 19, 2), bits(i, 16, 3));
        let dirs = [Round::N, Round::P, Round::M, Round::Z];
        if !bit(i, 21) {
            // Fixed-point conversions.
            let scale = bits(i, 10, 6);
            if ty > 1 || (!sf && scale < 32) {
                return Err(Stop::Undefined);
            }
            let fb = 64 - scale;
            match (rmode, opcode) {
                (3, 0 | 1) => self.s.set(rd as u8, fp!(dbl, to_int(a, Round::Z, opcode == 0, sf, fb))),
                (0, 2 | 3) => {
                    self.s.v[rd] = fp!(dbl, from_int(self.s.get(rn as u8), opcode == 2, sf, fb)) as u128
                }
                _ => return Err(Stop::Undefined),
            }
            return Ok(());
        }
        if bits(i, 10, 6) == 0 {
            let x = self.s.get(rn as u8);
            if opcode >= 6 {
                match (sf, ty, rmode, opcode) {
                    (false, 0, 0, 6) | (true, 1, 0, 6) => self.s.set(rd as u8, a),
                    (false, 0, 0, 7) => self.s.v[rd] = x as u32 as u128,
                    (true, 1, 0, 7) => self.s.v[rd] = x as u128,
                    (true, 2, 1, 6) => self.s.set(rd as u8, (self.s.v[rn] >> 64) as u64),
                    (true, 2, 1, 7) => self.s.v[rd] = self.s.v[rd] as u64 as u128 | (x as u128) << 64,
                    _ => return Err(Stop::Undefined),
                }
                return Ok(());
            }
            if ty > 1 || (opcode >= 2 && rmode != 0) {
                return Err(Stop::Undefined);
            }
            match opcode {
                2 | 3 => self.s.v[rd] = fp!(dbl, from_int(x, opcode == 2, sf, 0)) as u128,
                _ => {
                    let r = if opcode >= 4 { Round::A } else { dirs[rmode as usize] };
                    self.s.set(rd as u8, fp!(dbl, to_int(a, r, opcode & 1 == 0, sf, 0)));
                }
            }
            return Ok(());
        }
        if sf {
            return Err(Stop::Undefined);
        }
        if bits(i, 10, 5) == 0b10000 {
            let op = bits(i, 15, 6);
            let h = self.s.v[rn] as u64 & 0xffff;
            let r = match (ty, op) {
                (0, 5) => fp::s_to_d(a),
                (0, 7) => fp::s_to_h(a),
                (1, 4) => fp::d_to_s(a),
                (1, 7) => fp::d_to_h(a),
                (3, 4) => fp::h_to_s(h),
                (3, 5) => fp::h_to_d(h),
                (2 | 3, _) => return Err(Stop::Undefined),
                (_, 0) => a,
                (_, 1) => fp!(dbl, abs(a)),
                (_, 2) => fp!(dbl, neg(a)),
                (_, 3) => fp!(dbl, sqrt(a)),
                (_, 8..=11) => fp!(dbl, round_int(a, dirs[op as usize - 8])),
                (_, 12) => fp!(dbl, round_int(a, Round::A)),
                (_, 14 | 15) => fp!(dbl, round_int(a, Round::N)),
                _ => return Err(Stop::Undefined),
            };
            self.s.v[rd] = r as u128;
            return Ok(());
        }
        if ty > 1 {
            return Err(Stop::Undefined);
        }
        if bits(i, 10, 6) == 0b001000 {
            let with_zero = match bits(i, 0, 3) {
                0 => bit(i, 3),
                _ => return Err(Stop::Undefined),
            };
            self.s.nzcv = fp!(dbl, compare(a, if with_zero { 0 } else { b })) << 28;
            return Ok(());
        }
        if bits(i, 10, 3) == 0b100 {
            if rn != 0 {
                return Err(Stop::Undefined);
            }
            self.s.v[rd] = fp::expand_imm(bits(i, 13, 8) as u64, dbl) as u128;
            return Ok(());
        }
        let cond = bits(i, 12, 4) as u8;
        match bits(i, 10, 2) {
            1 => {
                self.s.nzcv = if self.s.cond(cond) { fp!(dbl, compare(a, b)) } else { bits(i, 0, 4) } << 28;
            }
            2 => {
                let r = match cond {
                    0 => fp!(dbl, mul(a, b)),
                    1 => fp!(dbl, div(a, b)),
                    2 => fp!(dbl, add(a, b)),
                    3 => fp!(dbl, sub(a, b)),
                    4 => fp!(dbl, max(a, b)),
                    5 => fp!(dbl, min(a, b)),
                    6 => fp!(dbl, maxnm(a, b)),
                    7 => fp!(dbl, minnm(a, b)),
                    8 => {
                        let p = fp!(dbl, mul(a, b));
                        fp!(dbl, neg(p))
                    }
                    _ => return Err(Stop::Undefined),
                };
                self.s.v[rd] = r as u128;
            }
            3 => self.s.v[rd] = if self.s.cond(cond) { a } else { b } as u128,
            _ => return Err(Stop::Undefined),
        }
        Ok(())
    }

    // ---- Advanced SIMD ----

    pub(crate) fn simd(&mut self, i: u32) -> Step {
        let scalar = bit(i, 28);
        if bit(i, 31) {
            return Err(Stop::Undefined);
        }
        let rd = bits(i, 0, 5) as usize;
        let f = F {
            i,
            q: bit(i, 30),
            u: bit(i, 29),
            scalar,
            size: bits(i, 22, 2),
            n: self.s.v[bits(i, 5, 5) as usize],
            m: self.s.v[bits(i, 16, 5) as usize],
            d: self.s.v[rd],
        };
        let r = if bit(i, 24) {
            if !bit(i, 10) {
                self.by_element(&f)?
            } else if bit(i, 23) {
                return Err(Stop::Undefined);
            } else if bits(i, 19, 4) != 0 {
                self.shift_imm(&f)?
            } else if scalar {
                return Err(Stop::Undefined);
            } else {
                modified_imm(&f)?
            }
        } else if bit(i, 21) {
            match (bits(i, 10, 2), bits(i, 17, 4)) {
                (1 | 3, _) => self.three_same(&f)?,
                (0, _) => self.three_different(&f)?,
                (2, 0) => self.two_misc(&f)?,
                (2, 8) if scalar => pairwise(&f)?,
                (2, 8) => across(&f)?,
                _ => return Err(Stop::Undefined),
            }
        } else if bit(i, 15) {
            return Err(Stop::Undefined);
        } else if f.size == 0 && bit(i, 10) {
            match self.copy(&f)? {
                Some(r) => r,
                None => return Ok(()), // wrote a general register
            }
        } else if scalar || bit(i, 10) {
            return Err(Stop::Undefined);
        } else if f.u {
            // EXT
            let pos = bits(i, 11, 4);
            if f.size != 0 || (!f.q && pos > 7) {
                return Err(Stop::Undefined);
            }
            let sh = pos * 8;
            if f.q {
                if sh == 0 { f.n } else { f.n >> sh | f.m << (128 - sh) }
            } else {
                let both = f.n as u64 as u128 | f.m << 64;
                (both >> sh) as u64 as u128
            }
        } else if bit(i, 11) {
            permute(&f)?
        } else if f.size == 0 {
            self.table(&f)
        } else {
            return Err(Stop::Undefined);
        };
        self.s.v[rd] = r;
        Ok(())
    }

    fn table(&self, f: &F) -> u128 {
        let (regs, tbx) = (bits(f.i, 13, 2) as usize + 1, bit(f.i, 12));
        let rn = bits(f.i, 5, 5) as usize;
        build(f.lanes(0), 0, |e| {
            let idx = lane(f.m, 0, e) as usize;
            if idx < regs * 16 {
                lane(self.s.v[(rn + idx / 16) % 32], 0, idx as u32 % 16)
            } else if tbx {
                lane(f.d, 0, e)
            } else {
                0
            }
        })
    }

    fn copy(&mut self, f: &F) -> Result<Option<u128>, Stop> {
        let (imm5, imm4) = (bits(f.i, 16, 5), bits(f.i, 11, 4));
        let size = imm5.trailing_zeros();
        if size > 3 {
            return Err(Stop::Undefined);
        }
        let idx = imm5 >> (size + 1);
        let es = 8u32 << size;
        let (rd, rn) = (bits(f.i, 0, 5) as u8, bits(f.i, 5, 5) as u8);
        let insert = |v: u64| {
            let at = idx * es;
            f.d & !((ones(es) as u128) << at) | ((v & ones(es)) as u128) << at
        };
        if f.scalar {
            return if !f.u && imm4 == 0 { Ok(Some(lane(f.n, size, idx) as u128)) } else { Err(Stop::Undefined) };
        }
        if f.u {
            if !f.q {
                return Err(Stop::Undefined);
            }
            return Ok(Some(insert(lane(f.n, size, imm4 >> size))));
        }
        let x = self.s.get(rn);
        Ok(match imm4 {
            0 | 1 if size == 3 && !f.q => return Err(Stop::Undefined),
            0 => Some(build(f.lanes(size), size, |_| lane(f.n, size, idx))),
            1 => Some(build(f.lanes(size), size, |_| x)),
            3 if f.q => Some(insert(x)),
            5 if size < 2 || (size == 2 && f.q) => {
                let v = sx(lane(f.n, size, idx), size) as u64;
                self.s.set(rd, if f.q { v } else { v as u32 as u64 });
                None
            }
            7 if f.q == (size == 3) => {
                self.s.set(rd, lane(f.n, size, idx));
                None
            }
            _ => return Err(Stop::Undefined),
        })
    }

    fn three_same(&mut self, f: &F) -> Value {
        let (op, u, size) = (bits(f.i, 11, 5), f.u, f.size);
        let (n, m, d) = (f.n, f.m, f.d);
        if op >= 24 {
            return fp_three_same(f, op);
        }
        if op == 3 {
            if f.scalar {
                return UNDEF;
            }
            let r = match (u, size) {
                (false, 0) => n & m,
                (false, 1) => n & !m,
                (false, 2) => n | m,
                (false, _) => n | !m,
                (true, 0) => n ^ m,
                (true, 1) => m ^ ((m ^ n) & d),
                (true, 2) => d ^ ((d ^ n) & m),
                (true, _) => d ^ ((d ^ n) & !m),
            };
            return Ok(if f.q { r } else { r as u64 as u128 });
        }
        if f.scalar {
            let ok = match op {
                1 | 5 | 9 | 11 => true,
                6 | 7 | 8 | 10 | 16 | 17 => size == 3,
                22 => true,
                _ => false,
            };
            if !ok {
                return UNDEF;
            }
        } else if size == 3 && (!f.q || matches!(op, 0 | 2 | 4 | 12..=15 | 18..=21)) {
            return UNDEF;
        }
        let k = f.lanes(size);
        let two = |g: &dyn Fn(u64, u64) -> u64| build(k, size, |e| g(lane(n, size, e), lane(m, size, e)));
        let v = |x: u64| val(x, size, u);
        let pair = |g: &dyn Fn(u64, u64) -> u64| {
            build(k, size, |e| {
                let (src, at) = if e < k / 2 { (n, 2 * e) } else { (m, 2 * e - k) };
                g(lane(src, size, at), lane(src, size, at + 1))
            })
        };
        let max = |a, b| if v(a) > v(b) { a } else { b };
        let min = |a, b| if v(a) < v(b) { a } else { b };
        let abd = |a, b| (v(a) - v(b)).unsigned_abs() as u64;
        Ok(match op {
            0 => two(&|a, b| ((v(a) + v(b)) >> 1) as u64),
            2 => two(&|a, b| ((v(a) + v(b) + 1) >> 1) as u64),
            4 => two(&|a, b| ((v(a) - v(b)) >> 1) as u64),
            1 => build(k, size, |e| self.sat_result(sat(v(lane(n, size, e)) + v(lane(m, size, e)), size, u))),
            5 => build(k, size, |e| self.sat_result(sat(v(lane(n, size, e)) - v(lane(m, size, e)), size, u))),
            6 => two(&|a, b| all(v(a) > v(b))),
            7 => two(&|a, b| all(v(a) >= v(b))),
            8..=11 => build(k, size, |e| {
                self.sat_result(shift_reg(lane(n, size, e), lane(m, size, e), size, u, op >= 10, op & 1 == 1))
            }),
            12 => two(&max),
            13 => two(&min),
            14 => two(&abd),
            15 => build(k, size, |e| lane(d, size, e).wrapping_add(abd(lane(n, size, e), lane(m, size, e)))),
            16 => two(&|a, b| if u { a.wrapping_sub(b) } else { a.wrapping_add(b) }),
            17 => two(&|a, b| all(if u { a == b } else { a & b != 0 })),
            18 => build(k, size, |e| {
                let p = lane(n, size, e).wrapping_mul(lane(m, size, e));
                let a = lane(d, size, e);
                if u { a.wrapping_sub(p) } else { a.wrapping_add(p) }
            }),
            19 if !u => two(&|a, b| a.wrapping_mul(b)),
            19 if size == 0 => two(&pmul),
            20 => pair(&max),
            21 => pair(&min),
            22 if size == 1 || size == 2 => {
                build(k, size, |e| self.sat_result(sqdmulh(lane(n, size, e), lane(m, size, e), size, u)))
            }
            23 if !u => pair(&|a, b| a.wrapping_add(b)),
            _ => return UNDEF,
        })
    }

    /// `acc ± 2ab` with saturation at both steps, for lanes of `size`.
    fn sqdmlal(&mut self, op: u32, acc: u64, a: u64, b: u64, size: u32) -> u64 {
        let p = 2 * sx(a, size) as i128 * sx(b, size) as i128;
        let p = self.sat_result(sat(p, size + 1, false));
        let (acc, p) = (sx(acc, size + 1) as i128, sx(p, size + 1) as i128);
        let r = match op {
            0 => acc + p,
            1 => acc - p,
            _ => p,
        };
        self.sat_result(sat(r, size + 1, false))
    }

    fn three_different(&mut self, f: &F) -> Value {
        let (op, u, size) = (bits(f.i, 12, 4), f.u, f.size);
        if size == 3 || (f.scalar && !matches!(op, 9 | 11 | 13)) {
            return UNDEF;
        }
        let (k, wide) = (f.half(), size + 1);
        let (n, m, d) = (f.part(f.n), f.part(f.m), f.d);
        let v = |x, e| val(lane(x, size, e), size, u);
        let long = |g: &dyn Fn(i128, i128) -> i128| build(k, wide, |e| g(v(n, e), v(m, e)) as u64);
        let acc = |g: &dyn Fn(i128, i128) -> i128| {
            build(k, wide, |e| lane(d, wide, e).wrapping_add(g(v(n, e), v(m, e)) as u64))
        };
        let high = |sub: bool| {
            build(k, size, |e| {
                let (a, b) = (lane(f.n, wide, e), lane(f.m, wide, e));
                let r = if sub { a.wrapping_sub(b) } else { a.wrapping_add(b) };
                let half = if u { 1 << ((8 << size) - 1) } else { 0 };
                r.wrapping_add(half) >> (8 << size)
            })
        };
        Ok(match op {
            0 => long(&|a, b| a + b),
            1 => build(k, wide, |e| lane(f.n, wide, e).wrapping_add(v(m, e) as u64)),
            2 => long(&|a, b| a - b),
            3 => build(k, wide, |e| lane(f.n, wide, e).wrapping_sub(v(m, e) as u64)),
            4 => f.narrow(high(false)),
            6 => f.narrow(high(true)),
            5 => acc(&|a, b| (a - b).abs()),
            7 => long(&|a, b| (a - b).abs()),
            8 => acc(&|a, b| a * b),
            10 => acc(&|a, b| -(a * b)),
            12 => long(&|a, b| a * b),
            9 | 11 | 13 if !u && size != 0 => build(k, wide, |e| {
                self.sqdmlal((op - 9) / 2, lane(d, wide, e), lane(n, size, e), lane(m, size, e), size)
            }),
            14 if !u && size == 0 => build(k, wide, |e| pmul(lane(n, 0, e), lane(m, 0, e))),
            _ => return UNDEF,
        })
    }

    fn two_misc(&mut self, f: &F) -> Value {
        let (op, u, size, n, d) = (bits(f.i, 12, 5), f.u, f.size, f.n, f.d);
        if matches!(op, 12..=15 | 22..=31) {
            return fp_two_misc(f, op);
        }
        if f.scalar {
            let ok = match op {
                3 | 7 => true,
                8..=11 => size == 3,
                18 => u,
                20 => true,
                _ => false,
            };
            if !ok {
                return UNDEF;
            }
        } else if size == 3 && !f.q && matches!(op, 3 | 7..=11) {
            return UNDEF;
        }
        let k = f.lanes(size);
        let es = 8u32 << size;
        let one = |g: &dyn Fn(u64) -> u64| build(k, size, |e| g(lane(n, size, e)));
        let s = |x: u64| sx(x, size);
        let addlp = |acc: bool| {
            build(k / 2, size + 1, |e| {
                let p = val(lane(n, size, 2 * e), size, u) + val(lane(n, size, 2 * e + 1), size, u);
                (p as u64).wrapping_add(if acc { lane(d, size + 1, e) } else { 0 })
            })
        };
        Ok(match op {
            0 | 1 => {
                // Reverse lanes inside each 64-, 32- or 16-bit container.
                let container = match (op, u) {
                    (0, false) => 3,
                    (0, true) => 2,
                    (1, false) => 1,
                    _ => return UNDEF,
                };
                if size >= container {
                    return UNDEF;
                }
                let flip = (1 << (container - size)) - 1;
                build(k, size, |e| lane(n, size, e ^ flip))
            }
            2 if size != 3 => addlp(false),
            6 if size != 3 => addlp(true),
            3 => build(k, size, |e| {
                // One operand is signed and the other unsigned.
                let r = val(lane(n, size, e), size, !u) + val(lane(d, size, e), size, u);
                self.sat_result(sat(r, size, u))
            }),
            4 if size != 3 => one(&|a| {
                let a = if u { a } else { (a ^ (s(a) >> 63) as u64) & ones(es) };
                (a.leading_zeros() - (64 - es)) as u64 - !u as u64
            }),
            5 if size == 0 && !u => one(&|a| a.count_ones() as u64),
            5 if size == 0 => one(&|a| !a),
            5 if size == 1 && u => build(f.lanes(0), 0, |e| (lane(n, 0, e) as u8).reverse_bits() as u64),
            7 => build(k, size, |e| {
                let a = s(lane(n, size, e)) as i128;
                self.sat_result(sat(if u { -a } else { a.abs() }, size, false))
            }),
            8 => one(&|a| all(if u { s(a) >= 0 } else { s(a) > 0 })),
            9 => one(&|a| all(if u { s(a) <= 0 } else { s(a) == 0 })),
            10 if !u => one(&|a| all(s(a) < 0)),
            11 => one(&|a| if u { a.wrapping_neg() } else { s(a).wrapping_abs() as u64 }),
            18 | 20 if size != 3 => {
                let r = build(f.half(), size, |e| {
                    let a = lane(n, size + 1, e);
                    match (op, u) {
                        (18, false) => a,
                        (18, true) => self.sat_result(sat(val(a, size + 1, false), size, true)),
                        _ => self.sat_result(sat(val(a, size + 1, u), size, u)),
                    }
                });
                f.narrow(r)
            }
            19 if u && size != 3 => {
                let src = f.part(n);
                build(f.half(), size + 1, |e| lane(src, size, e) << es)
            }
            _ => return UNDEF,
        })
    }

    fn shift_imm(&mut self, f: &F) -> Value {
        let (op, u, n, d) = (bits(f.i, 11, 5), f.u, f.n, f.d);
        let imm = bits(f.i, 16, 7);
        let size = (imm >> 3).ilog2();
        let es = 8u32 << size;
        let (right, left) = (2 * es - imm, imm - es);
        let k = f.lanes(size);
        if !(16..=20).contains(&op) {
            let ok = if f.scalar { size == 3 || op == 12 || op == 14 || op > 20 } else { size != 3 || f.q };
            if !ok {
                return UNDEF;
            }
        } else if size == 3 || (f.scalar && (op == 20 || (op < 18 && !u))) {
            return UNDEF;
        }
        let half = 8 >> size.min(3);
        let half = if f.scalar { 1 } else { half };
        Ok(match op {
            0 | 2 | 4 | 6 => build(k, size, |e| {
                let r = shr(val(lane(n, size, e), size, u), right, op & 4 != 0) as u64;
                if op & 2 != 0 { r.wrapping_add(lane(d, size, e)) } else { r }
            }),
            8 if u => build(k, size, |e| {
                let keep = if right == es { ones(es) } else { ones(es) & !(ones(es) >> right) };
                let r = if right == es { 0 } else { lane(n, size, e) >> right };
                lane(d, size, e) & keep | r
            }),
            10 => build(k, size, |e| {
                let r = lane(n, size, e) << left;
                if u { r | lane(d, size, e) & ((1 << left) - 1) } else { r }
            }),
            12 if u => build(k, size, |e| {
                let v = sx(lane(n, size, e), size) as i128;
                self.sat_result(shl_sat(v, left, size, true))
            }),
            14 => build(k, size, |e| {
                self.sat_result(shl_sat(val(lane(n, size, e), size, u), left, size, u))
            }),
            16..=19 => {
                // Source lanes are signed except in the UQ forms.
                let from_unsigned = op >= 18 && u;
                let r = build(half, size, |e| {
                    let v = shr(val(lane(n, size + 1, e), size + 1, from_unsigned), right, op & 1 == 1);
                    if op < 18 && !u { v as u64 } else { self.sat_result(sat(v, size, u)) }
                });
                f.narrow(r)
            }
            20 => {
                let src = f.part(n);
                build(half, size + 1, |e| (val(lane(src, size, e), size, u) << left) as u64)
            }
            28 if size >= 2 => build(k, size, |e| {
                fp!(size == 3, from_int(lane(n, size, e), !u, size == 3, right))
            }),
            31 if size >= 2 => build(k, size, |e| {
                fp!(size == 3, to_int(lane(n, size, e), Round::Z, !u, size == 3, right))
            }),
            _ => return UNDEF,
        })
    }

    fn by_element(&mut self, f: &F) -> Value {
        let (i, op, u, size) = (f.i, bits(f.i, 12, 4), f.u, f.size);
        let (l, m, h) = (bits(i, 21, 1), bits(i, 20, 1), bits(i, 11, 1));
        let float = matches!(op, 1 | 5 | 9);
        let (rm, idx) = match size {
            1 if !float => (bits(i, 16, 4), h << 2 | l << 1 | m),
            2 => (bits(i, 16, 5), h << 1 | l),
            3 if float && l == 0 && (f.q || f.scalar) => (bits(i, 16, 5), h),
            _ => return UNDEF,
        };
        let b = lane(self.s.v[rm as usize], size, idx);
        let (n, d, k) = (f.n, f.d, f.lanes(size));
        if float {
            let dbl = size == 3;
            if u && op != 9 {
                return UNDEF;
            }
            return Ok(build(k, size, |e| {
                let a = lane(n, size, e);
                match op {
                    1 => fp!(dbl, muladd(lane(d, size, e), a, b)),
                    5 => {
                        let a = fp!(dbl, neg(a));
                        fp!(dbl, muladd(lane(d, size, e), a, b))
                    }
                    _ if u => fp!(dbl, mulx(a, b)),
                    _ => fp!(dbl, mul(a, b)),
                }
            }));
        }
        if f.scalar && !matches!(op, 3 | 7 | 11 | 12 | 13) {
            return UNDEF;
        }
        let (src, wide, half) = (f.part(n), size + 1, f.half());
        Ok(match (op, u) {
            (0, true) => build(k, size, |e| lane(d, size, e).wrapping_add(lane(n, size, e).wrapping_mul(b))),
            (4, true) => build(k, size, |e| lane(d, size, e).wrapping_sub(lane(n, size, e).wrapping_mul(b))),
            (8, false) => build(k, size, |e| lane(n, size, e).wrapping_mul(b)),
            (2 | 6 | 10, _) => build(half, wide, |e| {
                let p = (val(lane(src, size, e), size, u) * val(b, size, u)) as u64;
                match op {
                    2 => lane(d, wide, e).wrapping_add(p),
                    6 => lane(d, wide, e).wrapping_sub(p),
                    _ => p,
                }
            }),
            (3 | 7 | 11, false) => build(half, wide, |e| {
                self.sqdmlal((op - 3) / 4, lane(d, wide, e), lane(src, size, e), b, size)
            }),
            (12 | 13, false) => {
                build(k, size, |e| self.sat_result(sqdmulh(lane(n, size, e), b, size, op == 13)))
            }
            _ => return UNDEF,
        })
    }
}

fn fp_three_same(f: &F, op: u32) -> Value {
    let (dbl, a) = (f.size & 1 == 1, f.size & 2 != 0);
    let (size, u) = (2 + dbl as u32, f.u);
    if f.scalar {
        let ok = matches!(
            (op, u, a),
            (27, false, false) | (28, false, false) | (28, true, _) | (29, true, _) | (31, false, _) | (26, true, true)
        );
        if !ok {
            return UNDEF;
        }
    } else if dbl && !f.q {
        return UNDEF;
    }
    let k = f.lanes(size);
    let (n, m, d) = (f.n, f.m, f.d);
    let two = |g: &dyn Fn(u64, u64) -> u64| Ok(build(k, size, |e| g(lane(n, size, e), lane(m, size, e))));
    let pair = |g: &dyn Fn(u64, u64) -> u64| {
        Ok(build(k, size, |e| {
            let (src, at) = if e < k / 2 { (n, 2 * e) } else { (m, 2 * e - k) };
            g(lane(src, size, at), lane(src, size, at + 1))
        }))
    };
    let abs = |x| fp!(dbl, abs(x));
    match (op, u, a) {
        (24, false, false) => two(&|x, y| fp!(dbl, maxnm(x, y))),
        (24, false, true) => two(&|x, y| fp!(dbl, minnm(x, y))),
        (24, true, false) => pair(&|x, y| fp!(dbl, maxnm(x, y))),
        (24, true, true) => pair(&|x, y| fp!(dbl, minnm(x, y))),
        (25, false, _) => Ok(build(k, size, |e| {
            let x = lane(n, size, e);
            let x = if a { fp!(dbl, neg(x)) } else { x };
            fp!(dbl, muladd(lane(d, size, e), x, lane(m, size, e)))
        })),
        (26, false, false) => two(&|x, y| fp!(dbl, add(x, y))),
        (26, false, true) => two(&|x, y| fp!(dbl, sub(x, y))),
        (26, true, false) => pair(&|x, y| fp!(dbl, add(x, y))),
        (26, true, true) => two(&|x, y| abs(fp!(dbl, sub(x, y)))),
        (27, false, false) => two(&|x, y| fp!(dbl, mulx(x, y))),
        (27, true, false) => two(&|x, y| fp!(dbl, mul(x, y))),
        (28, false, false) => two(&|x, y| all(fp!(dbl, eq(x, y)))),
        (28, true, false) => two(&|x, y| all(fp!(dbl, ge(x, y)))),
        (28, true, true) => two(&|x, y| all(fp!(dbl, gt(x, y)))),
        (29, true, false) => two(&|x, y| all(fp!(dbl, ge(abs(x), abs(y))))),
        (29, true, true) => two(&|x, y| all(fp!(dbl, gt(abs(x), abs(y))))),
        (30, false, false) => two(&|x, y| fp!(dbl, max(x, y))),
        (30, false, true) => two(&|x, y| fp!(dbl, min(x, y))),
        (30, true, false) => pair(&|x, y| fp!(dbl, max(x, y))),
        (30, true, true) => pair(&|x, y| fp!(dbl, min(x, y))),
        (31, false, false) => two(&|x, y| fp!(dbl, recip_step(x, y))),
        (31, false, true) => two(&|x, y| fp!(dbl, rsqrt_step(x, y))),
        (31, true, false) => two(&|x, y| fp!(dbl, div(x, y))),
        _ => UNDEF,
    }
}

fn fp_two_misc(f: &F, op: u32) -> Value {
    let (dbl, a) = (f.size & 1 == 1, f.size & 2 != 0);
    let (size, u, n) = (2 + dbl as u32, f.u, f.n);
    // Conversions between formats have their own lane rules.
    match (op, u, a) {
        (22, false, false) if !f.scalar => {
            let r = if dbl {
                build(2, 2, |e| fp::d_to_s(lane(n, 3, e)))
            } else {
                build(4, 1, |e| fp::s_to_h(lane(n, 2, e)))
            };
            return Ok(f.narrow(r));
        }
        (22, true, false) if dbl => {
            let k = if f.scalar { 1 } else { 2 };
            return Ok(f.narrow(build(k, 2, |e| fp::d_to_s_odd(lane(n, 3, e)))));
        }
        (23, false, false) if !f.scalar => {
            let src = f.part(n);
            return Ok(if dbl {
                build(2, 3, |e| fp::s_to_d(lane(src, 2, e)))
            } else {
                build(4, 2, |e| fp::h_to_s(lane(src, 1, e)))
            });
        }
        (22 | 23, ..) => return UNDEF,
        _ => {}
    }
    if f.scalar {
        if matches!(op, 15 | 24 | 25) || (op == 28 && a) || (op == 31 && u) {
            return UNDEF;
        }
    } else if (dbl && !f.q) || (op == 31 && !u) {
        return UNDEF;
    }
    let one = |g: &dyn Fn(u64) -> u64| Ok(build(f.lanes(size), size, |e| g(lane(n, size, e))));
    let round = |r| one(&|x| fp!(dbl, round_int(x, r)));
    let int = |r| one(&|x| fp!(dbl, to_int(x, r, !u, dbl, 0)));
    match (op, u, a) {
        (12, false, true) => one(&|x| all(fp!(dbl, gt(x, 0)))),
        (12, true, true) => one(&|x| all(fp!(dbl, ge(x, 0)))),
        (13, false, true) => one(&|x| all(fp!(dbl, eq(x, 0)))),
        (13, true, true) => one(&|x| all(fp!(dbl, ge(0, x)))),
        (14, false, true) => one(&|x| all(fp!(dbl, gt(0, x)))),
        (15, false, true) => one(&|x| fp!(dbl, abs(x))),
        (15, true, true) => one(&|x| fp!(dbl, neg(x))),
        (24, false, false) => round(Round::N),
        (24, true, false) => round(Round::A),
        (24, false, true) => round(Round::P),
        (25, false, false) => round(Round::M),
        (25, false, true) => round(Round::Z),
        (25, true, _) => round(Round::N),
        (26, _, false) => int(Round::N),
        (26, _, true) => int(Round::P),
        (27, _, false) => int(Round::M),
        (27, _, true) => int(Round::Z),
        (28, _, false) => int(Round::A),
        (28, false, true) if !dbl => one(&|x| fp::urecpe(x as u32) as u64),
        (28, true, true) if !dbl => one(&|x| fp::ursqrte(x as u32) as u64),
        (29, _, false) => one(&|x| fp!(dbl, from_int(x, !u, dbl, 0))),
        (29, false, true) => one(&|x| fp!(dbl, recip_estimate(x))),
        (29, true, true) => one(&|x| fp!(dbl, rsqrt_estimate(x))),
        (31, true, true) => one(&|x| fp!(dbl, sqrt(x))),
        (31, false, true) => one(&|x| fp!(dbl, recip_exponent(x))),
        _ => UNDEF,
    }
}

fn across(f: &F) -> Value {
    let (op, u, size, n) = (bits(f.i, 12, 5), f.u, f.size, f.n);
    if matches!(op, 12 | 15) {
        if !u || !f.q || size & 1 == 1 {
            return UNDEF;
        }
        let g = |a, b| match (op, size) {
            (12, 0) => fp::maxnm::<f32>(a, b),
            (12, _) => fp::minnm::<f32>(a, b),
            (_, 0) => fp::max::<f32>(a, b),
            _ => fp::min::<f32>(a, b),
        };
        let l = |e| lane(n, 2, e);
        return Ok(g(g(l(0), l(1)), g(l(2), l(3))) as u128);
    }
    if size == 3 || (size == 2 && !f.q) {
        return UNDEF;
    }
    let it = (0..f.lanes(size)).map(|e| val(lane(n, size, e), size, u));
    let (r, out) = match op {
        3 => (it.sum::<i128>(), size + 1),
        10 => (it.max().unwrap_or(0), size),
        26 => (it.min().unwrap_or(0), size),
        27 if !u => (it.sum(), size),
        _ => return UNDEF,
    };
    Ok((r as u64 & ones(8 << out)) as u128)
}

fn pairwise(f: &F) -> Value {
    let (op, u, n) = (bits(f.i, 12, 5), f.u, f.n);
    if !u {
        return if op == 27 && f.size == 3 {
            Ok(lane(n, 3, 0).wrapping_add(lane(n, 3, 1)) as u128)
        } else {
            UNDEF
        };
    }
    let (dbl, a) = (f.size & 1 == 1, f.size & 2 != 0);
    let size = 2 + dbl as u32;
    let (x, y) = (lane(n, size, 0), lane(n, size, 1));
    Ok(match (op, a) {
        (12, false) => fp!(dbl, maxnm(x, y)),
        (12, true) => fp!(dbl, minnm(x, y)),
        (13, false) => fp!(dbl, add(x, y)),
        (15, false) => fp!(dbl, max(x, y)),
        (15, true) => fp!(dbl, min(x, y)),
        _ => return UNDEF,
    } as u128)
}

fn permute(f: &F) -> Value {
    let (op, size) = (bits(f.i, 12, 3), f.size);
    if size == 3 && !f.q {
        return UNDEF;
    }
    let (k, second) = (f.lanes(size), op >> 2);
    let get = |from_m: bool, e| lane(if from_m { f.m } else { f.n }, size, e);
    Ok(build(k, size, |e| match op & 3 {
        1 => get(e >= k / 2, 2 * (e % (k / 2)) + second),
        2 => get(e & 1 == 1, (e & !1) + second),
        _ => get(e & 1 == 1, e / 2 + second * k / 2),
    }))
    .and_then(|r| if op & 3 == 0 { UNDEF } else { Ok(r) })
}

fn modified_imm(f: &F) -> Value {
    let i = f.i;
    let (op, cmode) = (f.u, bits(i, 12, 4));
    let imm8 = (bits(i, 16, 3) << 5 | bits(i, 5, 5)) as u64;
    if bit(i, 11) {
        return UNDEF;
    }
    let rep32 = |v: u64| v << 32 | v;
    let rep16 = |v: u64| rep32(v << 16 | v);
    let v = match cmode {
        0..=7 => rep32(imm8 << (8 * (cmode >> 1))),
        8..=11 => rep16(imm8 << (8 * (cmode >> 1 & 1))),
        12 => rep32(imm8 << 8 | 0xff),
        13 => rep32(imm8 << 16 | 0xffff),
        14 if !op => imm8 * 0x0101_0101_0101_0101,
        14 => (0..8).fold(0, |r, k| if imm8 >> k & 1 == 1 { r | 0xff << (k * 8) } else { r }),
        _ if !op => rep32(fp::expand_imm(imm8, false)),
        _ if f.q => fp::expand_imm(imm8, true),
        _ => return UNDEF,
    };
    let v = v as u128;
    let v = v << 64 | v;
    let r = match (cmode < 12 && cmode & 1 == 1, op) {
        (true, false) => f.d | v,
        (true, true) => f.d & !v,
        (false, true) if cmode < 14 => !v,
        _ => v,
    };
    Ok(if f.q { r } else { r as u64 as u128 })
}
