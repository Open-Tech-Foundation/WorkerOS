//! Random single-instruction test vectors, shared by the QEMU comparison
//! (`examples/cpudiff.rs`) and the golden test (`tests/golden.rs`).
#![allow(dead_code)]

use workeros_cpu::{Access, BlockCache, Cpu, Exit, Fault, Mem};

pub const CODE: u64 = 0x2000_0000;
pub const DATA: u64 = 0x1000_0000;
pub const DATA_LEN: usize = 4096;

pub struct Rng(u64);
impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x5851_f42d_4c95_7f2d)
    }
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// `0`/`1` fixed, `x` random, letters are general-register fields (0-15 or 31).
/// Loads and stores start with `M`.
pub const TEMPLATES: &[&str] = &[
    // integer, immediate
    "xxx100010xxxxxxxxxxxxxnnnnnddddd",
    "xxx100011xxxxxxxxxxxxxnnnnnddddd",
    "xxx100100xxxxxxxxxxxxxnnnnnddddd",
    "xxx100101xxxxxxxxxxxxxxxxxxddddd",
    "xxx100110xxxxxxxxxxxxxnnnnnddddd",
    "xxx100111x0mmmmmxxxxxxnnnnnddddd",
    "xxx10000xxxxxxxxxxxxxxxxxxxddddd",
    // integer, register
    "xxx01010xxxmmmmmxxxxxxnnnnnddddd",
    "xxx01011xxxmmmmmxxxxxxnnnnnddddd",
    "xxx01011001mmmmmxxxxxxnnnnnddddd",
    "xxx11010xxxmmmmmxxxxxxnnnnnddddd",
    "x10110101100000000xxxxnnnnnddddd",
    "x0011010110mmmmm00xxxxnnnnnddddd",
    "xx111010010mmmmmxxxxx0nnnnn0xxxx",
    "xxx11010100mmmmmxxxx0xnnnnnddddd",
    "xxx11010000mmmmm000000nnnnnddddd",
    "x0011011xxxmmmmmxaaaaannnnnddddd",
    "10011011x10mmmmm011111nnnnnddddd",
    // scalar floating point
    "x0011110xx1xxxxx000000nnnnnddddd",
    "x0011110xx0xxxxxxxxxxxnnnnnddddd",
    "00011110xx1xxxxxx10000xxxxxxxxxx",
    "00011110xx1xxxxx001000xxxxxxx000",
    "00011110xx1xxxxxxxx10000000xxxxx",
    "000111100x1xxxxxxxxxxxxxxxxxxxxx",
    "000111100x1xxxxxxxxx10xxxxxxxxxx",
    "000111110xxxxxxxxxxxxxxxxxxxxxxx",
    // vector
    "0xx01110xx1xxxxxxxxxx1xxxxxxxxxx",
    "0xx01110xx1xxxxx11xxx1xxxxxxxxxx",
    "0xx01110xx1xxxxxxxxxx1xxxxxxxxxx",
    "0xx01110xx1xxxxxxxxx00xxxxxxxxxx",
    "0xx01110xx10000xxxxx10xxxxxxxxxx",
    "0xx01110xx10000xxxxx10xxxxxxxxxx",
    "0xx01110xx11000xxxxx10xxxxxxxxxx",
    "0xx01110000xxxxx0xxxx1nnnnnddddd",
    "0x001110xx0xxxxx0xxx10xxxxxxxxxx",
    "0x001110000xxxxx0xxx00xxxxxxxxxx",
    "0x101110xx0xxxxx0xxxx0xxxxxxxxxx",
    "0xx0111100000xxxxxxxx1xxxxxxxxxx",
    "0xx011110xxxxxxxxxxxx1xxxxxxxxxx",
    "0xx011110xxxxxxxxxxxx1xxxxxxxxxx",
    "0xx01111xxxxxxxxxxxxx0xxxxxxxxxx",
    "0xx01110xxxxxxxxxxxxxxnnnnnddddd",
    // scalar SIMD
    "01x11110xx1xxxxxxxxxx1xxxxxxxxxx",
    "01x11110xx1xxxxxxxxx00xxxxxxxxxx",
    "01x11110xx10000xxxxx10xxxxxxxxxx",
    "01x11110xx11000xxxxx10xxxxxxxxxx",
    "01x11110000xxxxx0xxxx1xxxxxxxxxx",
    "01x111110xxxxxxxxxxxx1xxxxxxxxxx",
    "01x11111xxxxxxxxxxxxx0xxxxxxxxxx",
    // loads and stores
    "Mxx111x01xx000000xxxxxxnnnnnttttt",
    "Mxx111x00xx0xxxxxxxxxxxnnnnnttttt",
    "Mxx111x00xx1mmmmmxxxx10nnnnnttttt",
    "Mxx101x0xxxxxxxxxxaaaaannnnnttttt",
    "Mxx001000x1x11111xaaaaannnnnttttt",
    "Mxx00100010011111111111nnnnnttttt",
    "M0x0011000x000000xxxxxxnnnnnxxxxx",
    "M0x0011001x0mmmmmxxxxxxnnnnnxxxxx",
    "M0x0011010xx00000xxxxxxnnnnnxxxxx",
    "M0x0011011xxmmmmmxxxxxxnnnnnxxxxx",
];

fn instantiate(t: &str, r: &mut Rng) -> u32 {
    let mut fields = [None; 26];
    let mut seen = [0u32; 26];
    let mut w = 0;
    for c in t.bytes() {
        let b = match c {
            b'0' => 0,
            b'1' => 1,
            b'x' => r.next() as u32 >> 7 & 1,
            _ => {
                let k = (c - b'a') as usize;
                let v = *fields[k].get_or_insert_with(|| if r.below(8) == 0 { 31 } else { r.below(16) as u32 });
                seen[k] += 1;
                v >> (5 - seen[k]) & 1
            }
        };
        w = w << 1 | b;
    }
    w
}

/// Encodings left out: extensions that QEMU's CPU has and we do not advertise,
/// and register overlaps whose result the architecture leaves open.
fn skip(i: u32, mem: bool) -> bool {
    let (d, n, a) = (i & 31, i >> 5 & 31, i >> 10 & 31);
    let crc = i & 0x7fe0_f000 == 0x1ac0_4000 || i & 0x7fe0_f000 == 0x1ac0_5000;
    let pmull64 = i & 0xbfe0_fc00 == 0x0ee0_e000;
    let aes = i & 0xffff_0c00 == 0x4e28_0800;
    if !mem {
        // Conversions using x16-x30, which belong to the harness.
        let own = |r| (16..31).contains(&r);
        let clobbers = i & 0x7f20_fc00 == 0x1e20_0000 && (own(d) || own(n));
        return crc || pmull64 || aes || clobbers;
    }
    let vec = i >> 26 & 1 == 1;
    match i >> 27 & 7 {
        7 => {
            let writeback = i >> 24 & 1 == 0 && i >> 21 & 1 == 0 && i >> 10 & 1 == 1;
            // The base cannot also be a small offset.
            let same = i >> 21 & 1 == 1 && i >> 24 & 1 == 0 && i >> 16 & 31 == n;
            same || (!vec && writeback && d == n)
        }
        5 => {
            let writeback = i >> 23 & 1 == 1;
            let load = i >> 22 & 1 == 1;
            (load && d == a) || (!vec && writeback && (d == n || a == n))
        }
        1 if !vec => i >> 22 & 1 == 1 && i >> 21 & 1 == 1 && d == a,
        _ => false,
    }
}

#[derive(Clone)]
pub struct Case {
    pub insn: u32,
    pub nzcv: u32,
    pub sp: u64,
    pub x: [u64; 16],
    pub v: [u128; 32],
}

fn int_value(r: &mut Rng) -> u64 {
    match r.below(8) {
        0 => [0, 1, u64::MAX, 1 << 63, i64::MAX as u64, 0x8000_0000, 0x7fff_ffff, 0xffff_ffff][r.below(8) as usize],
        1 => r.below(130),
        2 => (r.below(130) as i64 - 65) as u64,
        3 => r.next() as u32 as u64,
        4 => r.next() as i32 as u64,
        _ => r.next(),
    }
}
fn f32_value(r: &mut Rng) -> u32 {
    const S: [u32; 16] = [
        0, 0x8000_0000, 0x3f80_0000, 0xbf80_0000, 0x7f80_0000, 0xff80_0000, 0x7fc0_0000, 0x7f80_0001, 0xffc1_2345,
        0x0000_0001, 0x007f_ffff, 0x7f7f_ffff, 0x4f00_0000, 0xcf00_0000, 0x3f00_0000, 0x4020_0000,
    ];
    match r.below(4) {
        0 => S[r.below(16) as usize],
        1 => ((r.below(2000) as f32 - 1000.0) / 8.0).to_bits(),
        2 => (r.next() as u32 & 0x807f_ffff) | (100 + r.below(60) as u32) << 23,
        _ => r.next() as u32,
    }
}
fn f64_value(r: &mut Rng) -> u64 {
    const S: [u64; 14] = [
        0, 1 << 63, 0x3ff0_0000_0000_0000, 0xbff0_0000_0000_0000, 0x7ff0_0000_0000_0000, 0xfff0_0000_0000_0000,
        0x7ff8_0000_0000_0000, 0x7ff0_0000_0000_0001, 0xfff8_1234_5678_9abc, 1, 0x000f_ffff_ffff_ffff,
        0x7fef_ffff_ffff_ffff, 0x43e0_0000_0000_0000, 0x41e0_0000_0000_0000,
    ];
    match r.below(5) {
        0 => S[r.below(14) as usize],
        1 => ((r.below(2000) as f64 - 1000.0) / 8.0).to_bits(),
        2 => (r.next() & 0x800f_ffff_ffff_ffff) | (990 + r.below(80)) << 52,
        3 => (r.next() & 0x800f_ffff_ffff_ffff) | (860 + r.below(300)) << 52,
        _ => r.next(),
    }
}
fn vec_value(r: &mut Rng) -> u128 {
    let mut four = |f: &mut dyn FnMut(&mut Rng) -> u32| (0..4).fold(0u128, |a, _| a << 32 | f(r) as u128);
    match four(&mut |r| r.below(6) as u32) as u32 {
        0 | 1 => four(&mut f32_value),
        2 | 3 => (f64_value(r) as u128) << 64 | f64_value(r) as u128,
        4 => (0..16).fold(0, |a, _| {
            a << 8 | [0, 1, 0x7f, 0x80, 0xff, r.next() as u8, r.below(20) as u8, 0][r.below(7) as usize] as u128
        }),
        _ => (r.next() as u128) << 64 | r.next() as u128,
    }
}

/// The case for this seed. Always the same for the same seed.
pub fn case(seed: u64) -> Case {
    let mut r = Rng::new(seed);
    let (insn, mem) = loop {
        let t = TEMPLATES[r.below(TEMPLATES.len() as u64) as usize];
        let mem = t.starts_with('M');
        let t = t.trim_start_matches('M');
        assert_eq!(t.len(), 32, "{t}");
        let i = instantiate(t, &mut r);
        if !skip(i, mem) {
            break (i, mem);
        }
    };
    let mut c = Case { insn, nzcv: (r.next() as u32) << 28, sp: 0, x: [0; 16], v: [0; 32] };
    c.x.iter_mut().for_each(|x| *x = int_value(&mut r));
    c.v.iter_mut().for_each(|v| *v = vec_value(&mut r));
    c.sp = int_value(&mut r) & !15;
    if mem {
        let (n, m) = ((insn >> 5 & 31) as usize, (insn >> 16 & 31) as usize);
        if m < 16 {
            c.x[m] = (r.below(65) as i64 - 32) as u64;
        }
        let mid = DATA + DATA_LEN as u64 / 2;
        let exclusive = insn >> 24 & 0x3f == 8;
        let base = if exclusive || n == 31 { mid } else { mid + r.below(16) };
        if n == 31 { c.sp = base } else { c.x[n] = base }
    }
    c
}

pub fn initial_byte(i: usize) -> u8 {
    (i as u32).wrapping_mul(2_654_435_761).to_be_bytes()[0]
}

/// Machine state after the instruction, in the layout the C harness writes.
#[derive(Clone, PartialEq, Debug)]
pub struct Outcome {
    /// 0 completed, 1 undefined instruction, 2 memory fault
    pub status: u64,
    pub nzcv: u64,
    pub qc: u64,
    pub sp: u64,
    pub x: [u64; 16],
    pub v: [u128; 32],
    pub mem: u64,
}
impl Outcome {
    pub const WORDS: usize = 5 + 16 + 64;
    pub fn words(&self) -> Vec<u64> {
        if self.status != 0 {
            return vec![self.status];
        }
        let mut w = vec![self.status, self.nzcv, self.qc, self.sp];
        w.extend(self.x);
        w.extend(self.v.iter().flat_map(|v| [*v as u64, (v >> 64) as u64]));
        w.push(self.mem);
        w
    }
    pub fn hash(&self) -> u32 {
        let h = fnv(self.words().iter().flat_map(|w| w.to_le_bytes()));
        (h ^ h >> 32) as u32
    }
}
pub fn fnv(bytes: impl Iterator<Item = u8>) -> u64 {
    bytes.fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

struct Flat {
    insn: u32,
    data: Vec<u8>,
}
impl Flat {
    fn range(&self, addr: u64, n: usize, access: Access) -> Result<usize, Fault> {
        let off = addr.wrapping_sub(DATA);
        if off <= (DATA_LEN - n) as u64 { Ok(off as usize) } else { Err(Fault { addr, access }) }
    }
}
impl Mem for Flat {
    fn load<const N: usize>(&mut self, addr: u64) -> Result<[u8; N], Fault> {
        let o = self.range(addr, N, Access::Read)?;
        Ok(self.data[o..o + N].try_into().unwrap())
    }
    fn store<const N: usize>(&mut self, addr: u64, v: [u8; N]) -> Result<(), Fault> {
        let o = self.range(addr, N, Access::Write)?;
        self.data[o..o + N].copy_from_slice(&v);
        Ok(())
    }
    fn cas<const N: usize>(&mut self, addr: u64, old: [u8; N], new: [u8; N]) -> Result<bool, Fault> {
        let same = self.load::<N>(addr)? == old;
        if same {
            self.store(addr, new)?;
        }
        Ok(same)
    }
    fn fetch(&mut self, _: u64) -> Result<u32, Fault> {
        Ok(self.insn)
    }
}

pub fn run(c: &Case, index: u64) -> Outcome {
    let mut m = Flat { insn: c.insn, data: (0..DATA_LEN).map(initial_byte).collect() };
    let mut cpu = Cpu::default();
    cpu.s.x[..16].copy_from_slice(&c.x);
    cpu.s.v = c.v;
    cpu.s.sp = c.sp;
    cpu.s.nzcv = c.nzcv;
    cpu.s.pc = CODE + 8 * index;
    let exit = cpu.step_one(&mut m, &mut BlockCache::default());
    let status = match exit {
        Exit::Budget => 0,
        Exit::Undefined(_) => 1,
        Exit::Fault(_) => 2,
        other => panic!("unexpected {other:?} for {:08x}", c.insn),
    };
    Outcome {
        status,
        nzcv: cpu.s.nzcv as u64,
        qc: (cpu.s.fpsr >> 27 & 1) as u64,
        sp: cpu.s.sp,
        x: cpu.s.x[..16].try_into().unwrap(),
        v: cpu.s.v,
        mem: fnv(m.data.into_iter()),
    }
}
