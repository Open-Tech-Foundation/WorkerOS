//! Floating-point arithmetic with ARM semantics.
//!
//! The host's `+`, `*` and so on give correctly rounded results for ordinary
//! numbers, but the bits of a NaN result differ between hosts and are
//! unspecified in wasm. So every operation here handles NaN itself, following
//! the ARM rules: a signalling NaN wins over a quiet one, then the first operand
//! wins, and an invalid operation gives the positive default NaN.
//!
//! Limits: rounding is always to nearest (even). `FPCR` rounding, flush-to-zero
//! and default-NaN modes are stored but not applied, and `FPSR` exception flags
//! other than `QC` are not set.

/// Rounding direction for float-to-integer operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Round {
    /// Nearest, ties to even.
    N,
    /// Towards plus infinity.
    P,
    /// Towards minus infinity.
    M,
    /// Towards zero.
    Z,
    /// Nearest, ties away from zero.
    A,
}

/// An IEEE format handled as raw bits: `f32` (in `u32`) or `f64` (in `u64`).
pub trait Float: Copy + PartialEq {
    const DEFAULT_NAN: u64;
    const SIGN: u64;
    const QUIET: u64;
    const FRAC_BITS: u32;
    const EXP_MAX: u64;
    fn from_bits(b: u64) -> Self;
    fn bits(self) -> u64;
    fn is_nan(self) -> bool;
    fn is_inf(self) -> bool;
    fn is_zero(self) -> bool;
    fn is_neg(self) -> bool;
    fn of(v: f64) -> Self;
    fn wide(self) -> f64;
    fn raw_add(self, o: Self) -> Self;
    fn raw_sub(self, o: Self) -> Self;
    fn raw_mul(self, o: Self) -> Self;
    fn raw_div(self, o: Self) -> Self;
    fn raw_sqrt(self) -> Self;
    fn raw_fma(self, m: Self, a: Self) -> Self;
    fn less(self, o: Self) -> bool;
    fn raw_round(self, r: Round) -> Self;
    fn from_i64(v: i64) -> Self;
    fn from_u64(v: u64) -> Self;
}

macro_rules! float_impl {
    ($f:ty, $b:ty, $nan:expr, $frac:expr, $emax:expr) => {
        impl Float for $f {
            const DEFAULT_NAN: u64 = $nan;
            const SIGN: u64 = 1 << (<$b>::BITS - 1);
            const QUIET: u64 = 1 << ($frac - 1);
            const FRAC_BITS: u32 = $frac;
            const EXP_MAX: u64 = $emax;
            #[inline]
            fn from_bits(b: u64) -> Self {
                <$f>::from_bits(b as $b)
            }
            #[inline]
            fn bits(self) -> u64 {
                self.to_bits() as u64
            }
            #[inline]
            fn is_nan(self) -> bool {
                <$f>::is_nan(self)
            }
            fn is_inf(self) -> bool {
                self.is_infinite()
            }
            fn is_zero(self) -> bool {
                self == 0.0
            }
            fn is_neg(self) -> bool {
                self.is_sign_negative()
            }
            fn of(v: f64) -> Self {
                v as $f
            }
            fn wide(self) -> f64 {
                self as f64
            }
            #[inline]
            fn raw_add(self, o: Self) -> Self {
                self + o
            }
            #[inline]
            fn raw_sub(self, o: Self) -> Self {
                self - o
            }
            #[inline]
            fn raw_mul(self, o: Self) -> Self {
                self * o
            }
            #[inline]
            fn raw_div(self, o: Self) -> Self {
                self / o
            }
            fn raw_sqrt(self) -> Self {
                self.sqrt()
            }
            fn raw_fma(self, m: Self, a: Self) -> Self {
                self.mul_add(m, a)
            }
            #[inline]
            fn less(self, o: Self) -> bool {
                self < o
            }
            fn raw_round(self, r: Round) -> Self {
                match r {
                    Round::N => self.round_ties_even(),
                    Round::P => self.ceil(),
                    Round::M => self.floor(),
                    Round::Z => self.trunc(),
                    Round::A => self.round(),
                }
            }
            fn from_i64(v: i64) -> Self {
                v as $f
            }
            fn from_u64(v: u64) -> Self {
                v as $f
            }
        }
    };
}
float_impl!(f32, u32, 0x7fc0_0000, 23, 0xff);
float_impl!(f64, u64, 0x7ff8_0000_0000_0000, 52, 0x7ff);

fn signalling<F: Float>(b: u64) -> bool {
    F::from_bits(b).is_nan() && b & F::QUIET == 0
}

/// The NaN result for these operands, in priority order, if any is a NaN.
fn nan_of<F: Float>(ops: &[u64]) -> Option<u64> {
    ops.iter()
        .find(|&&b| signalling::<F>(b))
        .or_else(|| ops.iter().find(|&&b| F::from_bits(b).is_nan()))
        .map(|b| b | F::QUIET)
}

fn finish<F: Float>(r: F) -> u64 {
    if r.is_nan() {
        F::DEFAULT_NAN
    } else {
        r.bits()
    }
}

#[inline]
fn binary<F: Float>(a: u64, b: u64, op: impl Fn(F, F) -> F) -> u64 {
    let r = op(F::from_bits(a), F::from_bits(b));
    if !r.is_nan() {
        return r.bits();
    }
    nan_of::<F>(&[a, b]).unwrap_or(F::DEFAULT_NAN)
}

pub fn add<F: Float>(a: u64, b: u64) -> u64 {
    binary::<F>(a, b, F::raw_add)
}
pub fn sub<F: Float>(a: u64, b: u64) -> u64 {
    binary::<F>(a, b, F::raw_sub)
}
pub fn mul<F: Float>(a: u64, b: u64) -> u64 {
    binary::<F>(a, b, F::raw_mul)
}
pub fn div<F: Float>(a: u64, b: u64) -> u64 {
    binary::<F>(a, b, F::raw_div)
}
pub fn neg<F: Float>(a: u64) -> u64 {
    a ^ F::SIGN
}
pub fn abs<F: Float>(a: u64) -> u64 {
    a & !F::SIGN
}
pub fn sqrt<F: Float>(a: u64) -> u64 {
    nan_of::<F>(&[a]).unwrap_or_else(|| finish(F::from_bits(a).raw_sqrt()))
}

/// `a + n * m` with a single rounding.
pub fn muladd<F: Float>(a: u64, n: u64, m: u64) -> u64 {
    let (fa, fn_, fm) = (F::from_bits(a), F::from_bits(n), F::from_bits(m));
    let invalid = (fn_.is_inf() && fm.is_zero()) || (fn_.is_zero() && fm.is_inf());
    if invalid && fa.is_nan() && !signalling::<F>(a) {
        return F::DEFAULT_NAN;
    }
    nan_of::<F>(&[a, n, m]).unwrap_or_else(|| finish(fn_.raw_fma(fm, fa)))
}

/// Multiply, but infinity times zero is ±2.
pub fn mulx<F: Float>(a: u64, b: u64) -> u64 {
    let (x, y) = (F::from_bits(a), F::from_bits(b));
    if (x.is_inf() && y.is_zero()) || (x.is_zero() && y.is_inf()) {
        return F::of(2.0).bits() | ((a ^ b) & F::SIGN);
    }
    mul::<F>(a, b)
}

fn pick<F: Float>(a: u64, b: u64, max: bool) -> u64 {
    let (x, y) = (F::from_bits(a), F::from_bits(b));
    if x.is_zero() && y.is_zero() {
        // -0 is less than +0.
        return if max { a & b } else { a | b };
    }
    if x.less(y) == max {
        b
    } else {
        a
    }
}
pub fn max<F: Float>(a: u64, b: u64) -> u64 {
    nan_of::<F>(&[a, b]).unwrap_or_else(|| pick::<F>(a, b, true))
}
pub fn min<F: Float>(a: u64, b: u64) -> u64 {
    nan_of::<F>(&[a, b]).unwrap_or_else(|| pick::<F>(a, b, false))
}

/// `maxNum`/`minNum`: a single quiet NaN is ignored.
fn pick_nm<F: Float>(a: u64, b: u64, is_max: bool) -> u64 {
    if !signalling::<F>(a) && !signalling::<F>(b) {
        match (F::from_bits(a).is_nan(), F::from_bits(b).is_nan()) {
            (true, false) => return b,
            (false, true) => return a,
            _ => {}
        }
    }
    nan_of::<F>(&[a, b]).unwrap_or_else(|| pick::<F>(a, b, is_max))
}
pub fn maxnm<F: Float>(a: u64, b: u64) -> u64 {
    pick_nm::<F>(a, b, true)
}
pub fn minnm<F: Float>(a: u64, b: u64) -> u64 {
    pick_nm::<F>(a, b, false)
}

/// The NZCV result of comparing `a` with `b`, in bits 3–0.
pub fn compare<F: Float>(a: u64, b: u64) -> u32 {
    let (x, y) = (F::from_bits(a), F::from_bits(b));
    if x.is_nan() || y.is_nan() {
        0b0011
    } else if x == y {
        0b0110
    } else if x.less(y) {
        0b1000
    } else {
        0b0010
    }
}
pub fn eq<F: Float>(a: u64, b: u64) -> bool {
    F::from_bits(a) == F::from_bits(b)
}
pub fn gt<F: Float>(a: u64, b: u64) -> bool {
    F::from_bits(b).less(F::from_bits(a))
}
pub fn ge<F: Float>(a: u64, b: u64) -> bool {
    gt::<F>(a, b) || eq::<F>(a, b)
}

pub fn round_int<F: Float>(a: u64, r: Round) -> u64 {
    nan_of::<F>(&[a]).unwrap_or_else(|| {
        let v = F::from_bits(a).raw_round(r).bits();
        // A result of zero keeps the operand's sign.
        (v & !F::SIGN) | (a & F::SIGN)
    })
}

/// Float to integer, saturating; NaN gives 0. `fbits` is the fixed-point scale.
pub fn to_int<F: Float>(a: u64, r: Round, signed: bool, is64: bool, fbits: u32) -> u64 {
    let v = (F::from_bits(a).wide() * 2f64.powi(fbits as i32)).raw_round(r);
    match (signed, is64) {
        (true, true) => v as i64 as u64,
        (false, true) => v as u64,
        (true, false) => v as i32 as u32 as u64,
        (false, false) => v as u32 as u64,
    }
}

/// Integer to float with one rounding. `fbits` is the fixed-point scale.
pub fn from_int<F: Float>(v: u64, signed: bool, is64: bool, fbits: u32) -> u64 {
    let f = match (signed, is64) {
        (true, true) => F::from_i64(v as i64),
        (true, false) => F::from_i64(v as u32 as i32 as i64),
        (false, true) => F::from_u64(v),
        (false, false) => F::from_u64(v as u32 as u64),
    };
    f.raw_mul(F::of(2f64.powi(-(fbits as i32)))).bits()
}

// ---- conversions between formats ----

pub fn s_to_d(a: u64) -> u64 {
    let f = f32::from_bits(a as u32);
    if f.is_nan() {
        return ((a & 0x8000_0000) << 32) | 0x7ff8_0000_0000_0000 | ((a & 0x3f_ffff) << 29);
    }
    (f as f64).to_bits()
}

pub fn d_to_s(a: u64) -> u64 {
    let f = f64::from_bits(a);
    if f.is_nan() {
        return ((a >> 32) & 0x8000_0000) | 0x7fc0_0000 | ((a >> 29) & 0x3f_ffff);
    }
    (f as f32).to_bits() as u64
}

/// Double to single, rounding to odd (`FCVTXN`).
pub fn d_to_s_odd(a: u64) -> u64 {
    let f = f64::from_bits(a);
    if f.is_nan() || f.is_infinite() || f == 0.0 {
        return d_to_s(a);
    }
    let near = f as f32;
    if near as f64 == f {
        return near.to_bits() as u64;
    }
    // Truncate towards zero, then set the low bit because the result is inexact.
    let mut bits = near.to_bits();
    if (near as f64).abs() > f.abs() {
        bits -= 1;
    }
    (bits | 1) as u64
}

pub fn h_to_d(h: u64) -> u64 {
    let sign = (h & 0x8000) << 48;
    let (exp, frac) = ((h >> 10) & 0x1f, h & 0x3ff);
    match (exp, frac) {
        (0, 0) => sign,
        (0, _) => sign | (frac as f64 * 2f64.powi(-24)).to_bits(),
        (0x1f, 0) => sign | 0x7ff0_0000_0000_0000,
        (0x1f, _) => sign | 0x7ff8_0000_0000_0000 | (frac << 42),
        _ => sign | ((exp + 1023 - 15) << 52) | (frac << 42),
    }
}

pub fn d_to_h(a: u64) -> u64 {
    let sign = (a >> 48) & 0x8000;
    let f = f64::from_bits(a & !(1 << 63));
    if f.is_nan() {
        return sign | 0x7e00 | ((a >> 42) & 0x1ff);
    }
    if f >= 65520.0 {
        return sign | 0x7c00;
    }
    if f < 2f64.powi(-14) {
        // Subnormal: units of 2^-24. A carry into the exponent is correct.
        return sign | (f * 2f64.powi(24)).round_ties_even() as u64;
    }
    let bits = f.to_bits();
    let exp = (bits >> 52) + 15 - 1023;
    let frac = bits & ((1 << 52) - 1);
    let mut r = (exp << 10) | (frac >> 42);
    let rest = frac & ((1 << 42) - 1);
    if rest > 1 << 41 || (rest == 1 << 41 && r & 1 == 1) {
        r += 1;
    }
    sign | r
}

pub fn h_to_s(h: u64) -> u64 {
    d_to_s(h_to_d(h))
}
pub fn s_to_h(s: u64) -> u64 {
    d_to_h(s_to_d(s))
}

// ---- estimates and steps ----

fn recip_table(a: u64) -> u64 {
    let b = (1 << 19) / (a * 2 + 1);
    b.div_ceil(2)
}

fn rsqrt_table(a: u64) -> u64 {
    let a = if a < 256 { a * 2 + 1 } else { ((a >> 1 << 1) + 1) * 2 };
    let mut b = 512;
    while a * (b + 1) * (b + 1) < 1 << 28 {
        b += 1;
    }
    b.div_ceil(2)
}

/// Split into sign, exponent and a fraction aligned to 52 bits.
fn split<F: Float>(a: u64) -> (u64, i64, u64) {
    let exp = (a >> F::FRAC_BITS) & F::EXP_MAX;
    let frac = (a & ((1 << F::FRAC_BITS) - 1)) << (52 - F::FRAC_BITS);
    (a & F::SIGN, exp as i64, frac)
}
fn join<F: Float>(sign: u64, exp: i64, frac: u64) -> u64 {
    sign | ((exp as u64) << F::FRAC_BITS) | (frac >> (52 - F::FRAC_BITS))
}
const FRAC52: u64 = (1 << 52) - 1;

pub fn recip_estimate<F: Float>(a: u64) -> u64 {
    if let Some(n) = nan_of::<F>(&[a]) {
        return n;
    }
    let f = F::from_bits(a);
    let (sign, mut exp, mut frac) = split::<F>(a);
    let inf = sign | (F::EXP_MAX << F::FRAC_BITS);
    if f.is_inf() {
        return sign;
    }
    if f.is_zero() || (exp == 0 && frac < 1 << 50) {
        return inf;
    }
    if exp == 0 {
        if frac >> 51 == 0 {
            exp = -1;
            frac = (frac << 2) & FRAC52;
        } else {
            frac = (frac << 1) & FRAC52;
        }
    }
    let est = recip_table(256 | (frac >> 44));
    let mut rexp = 2 * (F::EXP_MAX as i64 >> 1) - 1 - exp;
    let mut rfrac = (est & 0xff) << 44;
    if rexp == 0 {
        rfrac = (1 << 51) | (rfrac >> 1);
    } else if rexp == -1 {
        rfrac = (1 << 50) | (rfrac >> 2);
        rexp = 0;
    }
    join::<F>(sign, rexp, rfrac)
}

pub fn rsqrt_estimate<F: Float>(a: u64) -> u64 {
    if let Some(n) = nan_of::<F>(&[a]) {
        return n;
    }
    let f = F::from_bits(a);
    let (sign, mut exp, mut frac) = split::<F>(a);
    if f.is_zero() {
        return sign | (F::EXP_MAX << F::FRAC_BITS);
    }
    if sign != 0 {
        return F::DEFAULT_NAN;
    }
    if f.is_inf() {
        return 0;
    }
    if exp == 0 {
        while frac >> 51 == 0 {
            frac <<= 1;
            exp -= 1;
        }
        frac = (frac << 1) & FRAC52;
    }
    let scaled = if exp & 1 == 0 { 256 | (frac >> 44) } else { 128 | (frac >> 45) };
    let bias3 = 3 * (F::EXP_MAX as i64 >> 1) - 1;
    join::<F>(0, (bias3 - exp) >> 1, (rsqrt_table(scaled) & 0xff) << 44)
}

/// `2 - a * b`, fused.
pub fn recip_step<F: Float>(a: u64, b: u64) -> u64 {
    let a = neg::<F>(a);
    if mulx_special::<F>(a, b) {
        return F::of(2.0).bits();
    }
    nan_of::<F>(&[a, b])
        .unwrap_or_else(|| finish(F::from_bits(a).raw_fma(F::from_bits(b), F::of(2.0))))
}

/// `(3 - a * b) / 2`, fused.
pub fn rsqrt_step<F: Float>(a: u64, b: u64) -> u64 {
    let a = neg::<F>(a);
    if mulx_special::<F>(a, b) {
        return F::of(1.5).bits();
    }
    nan_of::<F>(&[a, b]).unwrap_or_else(|| {
        let (x, y, half) = (F::from_bits(a), F::from_bits(b), F::of(0.5));
        // Halve the larger factor, so that halving is exact.
        let (x, y) = if x.wide().abs() > 1.0 { (x.raw_mul(half), y) } else { (x, y.raw_mul(half)) };
        finish(x.raw_fma(y, F::of(1.5)))
    })
}
fn mulx_special<F: Float>(a: u64, b: u64) -> bool {
    let (x, y) = (F::from_bits(a), F::from_bits(b));
    (x.is_inf() && y.is_zero()) || (x.is_zero() && y.is_inf())
}

pub fn recip_exponent<F: Float>(a: u64) -> u64 {
    if let Some(n) = nan_of::<F>(&[a]) {
        return n;
    }
    let exp = (a >> F::FRAC_BITS) & F::EXP_MAX;
    let e = if exp == 0 { F::EXP_MAX - 1 } else { !exp & F::EXP_MAX };
    (a & F::SIGN) | (e << F::FRAC_BITS)
}

/// Integer reciprocal estimate (`URECPE`).
pub fn urecpe(a: u32) -> u32 {
    if a >> 31 == 0 {
        u32::MAX
    } else {
        (recip_table((a >> 23) as u64) << 23) as u32
    }
}
/// Integer reciprocal square-root estimate (`URSQRTE`).
pub fn ursqrte(a: u32) -> u32 {
    if a >> 30 == 0 {
        u32::MAX
    } else {
        (rsqrt_table((a >> 23) as u64) << 23) as u32
    }
}

/// Expand the 8-bit `FMOV` immediate.
pub fn expand_imm(imm8: u64, double: bool) -> u64 {
    let (s, b6, low) = (imm8 >> 7, (imm8 >> 6) & 1, imm8 & 0x3f);
    if double {
        (s << 63) | ((b6 ^ 1) << 62) | (if b6 == 1 { 0xff << 54 } else { 0 }) | (low << 48)
    } else {
        (s << 31) | ((b6 ^ 1) << 30) | (if b6 == 1 { 0x1f << 25 } else { 0 }) | (low << 19)
    }
}
