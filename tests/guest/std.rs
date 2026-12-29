// Exercises the Rust standard library. Output must not depend on addresses or time.
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{BufRead, Read, Seek, SeekFrom, Write};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    println!("args {args:?} arch {}", std::env::consts::ARCH);

    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut words = 0;
    for line in std::io::stdin().lock().lines() {
        for w in line.unwrap().split_whitespace() {
            words += 1;
            *counts.entry(w.to_lowercase()).or_default() += 1;
        }
    }
    let sorted: BTreeMap<_, _> = counts.iter().collect();
    println!("{words} words {sorted:?}");

    let mut v: Vec<f64> = (0..5000).map(|i| ((i * 7919) % 5003) as f64 / 3.0).collect();
    v.sort_by(|a, b| b.partial_cmp(a).unwrap());
    println!("{:?} {:.6} {:e}", &v[..3], v.iter().sum::<f64>(), v[100]);
    println!("{} {:?} {}", f32::MAX, "0.1".parse::<f32>(), u128::MAX / 3);

    let mut q: VecDeque<u64> = (0..100).collect();
    for i in 0..100_000u64 {
        let x = q.pop_front().unwrap();
        q.push_back(x.wrapping_mul(6364136223846793005).rotate_left(17) ^ i);
    }
    println!("{:016x}", q.iter().fold(0, |a, b| a ^ b));

    let p = "/tmp/workeros-std";
    let mut f = std::fs::File::options().create(true).truncate(true).read(true).write(true).open(p).unwrap();
    f.write_all("héllo wörld\n".repeat(1000).as_bytes()).unwrap();
    f.seek(SeekFrom::End(-13)).unwrap();
    let mut s = String::new();
    f.read_to_string(&mut s).unwrap();
    println!("{s:?} {} {:?}", f.metadata().unwrap().len(), std::fs::read("/missing").unwrap_err().kind());

    let start = std::time::Instant::now();
    let r = std::panic::catch_unwind(|| {
        let v: Vec<i32> = Vec::new();
        v[std::hint::black_box(3)]
    });
    println!("panic caught {} time ok {}", r.is_err(), start.elapsed().as_secs() < 60);
    std::process::exit(5);
}
