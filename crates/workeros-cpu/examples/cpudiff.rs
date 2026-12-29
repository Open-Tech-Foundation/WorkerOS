//! Compare the emulator with QEMU. Use `tests/toolchain/cpudiff.sh`.
//!
//! `cpudiff gen COUNT FIRST_SEED FILE` writes inputs for `cpudiff.c`;
//! `cpudiff check COUNT FIRST_SEED FILE [GOLDEN]` compares its results, and
//! records them as the golden file if asked.

#[path = "../tests/common/mod.rs"]
mod common;
use common::{case, run, Outcome};
use std::collections::BTreeMap;
use std::io::{BufReader, BufWriter, Read, Write};

fn main() -> std::io::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let (count, first): (u64, u64) = (a[2].parse().unwrap(), a[3].parse().unwrap());
    if a[1] == "gen" {
        let mut out = BufWriter::new(std::fs::File::create(&a[4])?);
        for i in 0..count {
            let c = case(first + i);
            let mut w = vec![c.insn as u64, c.nzcv as u64, c.sp];
            w.extend(c.x);
            w.extend(c.v.iter().flat_map(|v| [*v as u64, (v >> 64) as u64]));
            for w in w {
                out.write_all(&w.to_le_bytes())?;
            }
        }
        return out.flush();
    }
    let mut inp = BufReader::new(std::fs::File::open(&a[4])?);
    let mut golden = Vec::new();
    let mut bad: BTreeMap<u32, (u32, String)> = BTreeMap::new();
    let (mut wrong, mut status) = (0, [0u64; 3]);
    for i in 0..count {
        let mut buf = [0u8; Outcome::WORDS * 8];
        inp.read_exact(&mut buf)?;
        let w: Vec<u64> = buf.chunks(8).map(|b| u64::from_le_bytes(b.try_into().unwrap())).collect();
        let want = Outcome {
            status: w[0],
            nzcv: w[1],
            qc: w[2],
            sp: w[3],
            x: w[4..20].try_into().unwrap(),
            v: std::array::from_fn(|k| w[20 + 2 * k] as u128 | (w[21 + 2 * k] as u128) << 64),
            mem: w[84],
        };
        status[want.status as usize] += 1;
        let c = case(first + i);
        let got = run(&c, i);
        golden.extend(c.insn.to_le_bytes());
        golden.extend(want.hash().to_le_bytes());
        if got.words() == want.words() {
            continue;
        }
        wrong += 1;
        let mut s = format!("seed {} insn {:08x} (qemu | ours)", first + i, c.insn);
        if got.status != want.status {
            s += &format!(" status {} | {}", want.status, got.status);
        } else {
            for (name, q, o) in [("nzcv", want.nzcv, got.nzcv), ("qc", want.qc, got.qc), ("sp", want.sp, got.sp), ("mem", want.mem, got.mem)] {
                if q != o {
                    s += &format!(" {name} {q:x} | {o:x}");
                }
            }
            (0..16).filter(|&r| want.x[r] != got.x[r]).for_each(|r| s += &format!(" x{r} {:x} | {:x}", want.x[r], got.x[r]));
            (0..32).filter(|&r| want.v[r] != got.v[r]).for_each(|r| s += &format!(" v{r} {:032x} | {:032x}", want.v[r], got.v[r]));
            let (n, m, d) = (c.insn >> 5 & 31, c.insn >> 16 & 31, c.insn & 31);
            s += &format!("\n      in: n {:032x} m {:032x} d {:032x}", c.v[n as usize], c.v[m as usize], c.v[d as usize]);
        }
        // Group by opcode, ignoring the register fields.
        bad.entry(c.insn & 0xffe0_fc00).or_insert((0, s)).0 += 1;
    }
    for (n, s) in bad.values().take(40) {
        println!("{n:4}x {s}");
    }
    println!("{count} cases: {wrong} differ; QEMU completed {}, undefined {}, faulted {}", status[0], status[1], status[2]);
    if wrong > 0 {
        std::process::exit(1);
    }
    if let Some(p) = a.get(5) {
        std::fs::write(p, golden)?;
    }
    Ok(())
}
