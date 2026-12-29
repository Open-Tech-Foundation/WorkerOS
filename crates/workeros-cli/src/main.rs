//! `workeros`: runs ARM64 programs on the WorkerOS kernel, without a browser.

use std::io::{Read, Write};
use std::process::ExitCode;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use workeros_kernel::program::{Config, Event, Host, Input, Program, Stream};
use workeros_kernel::vfs::{MemVfs, OpenOptions, Vfs};

const USAGE: &str = "usage: workeros run [--trace] [--stats] <program> [args]...
       workeros --version

  --trace   print every system call
  --stats   print instructions, time and memory at the end";

struct Native {
    start: Instant,
    trace: bool,
    random: std::fs::File,
    input: Option<Input>,
}

impl Native {
    /// Wait for input. Only called when the program has nothing else to do.
    fn wait_for_input(&mut self) {
        let _ = std::io::stdout().flush();
        let mut buf = vec![0; 65536];
        self.input = Some(match std::io::stdin().read(&mut buf) {
            Ok(n) if n > 0 => {
                buf.truncate(n);
                Input::Data(buf)
            }
            _ => Input::Eof,
        });
    }
}

impl Host for Native {
    fn realtime(&self) -> u64 {
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64)
    }
    fn monotonic(&self) -> u64 {
        self.start.elapsed().as_nanos() as u64
    }
    fn random(&mut self, buf: &mut [u8]) {
        self.random.read_exact(buf).expect("cannot read /dev/urandom");
    }
    fn output(&mut self, stream: Stream, data: &[u8]) {
        // A closed pipe on our side is not the program's problem.
        let _ = match stream {
            Stream::Out => std::io::stdout().write_all(data),
            Stream::Err => {
                let _ = std::io::stdout().flush();
                std::io::stderr().write_all(data)
            }
        };
    }
    fn input(&mut self, max: usize) -> Input {
        match self.input.take() {
            None => Input::Pending,
            Some(Input::Data(mut d)) => {
                if d.len() > max {
                    self.input = Some(Input::Data(d.split_off(max)));
                }
                Input::Data(d)
            }
            Some(end) => {
                self.input = Some(end.clone());
                end
            }
        }
    }
    fn input_ready(&mut self) -> bool {
        self.input.is_some()
    }
    fn trace(&mut self, line: std::fmt::Arguments) {
        eprintln!("[workeros] {line}");
    }
    fn tracing(&self) -> bool {
        self.trace
    }
}

fn run(file: &str, args: &[&str], trace: bool, stats: bool) -> Result<ExitCode, String> {
    let data = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
    let random = std::fs::File::open("/dev/urandom").map_err(|e| format!("/dev/urandom: {e}"))?;
    let mut host = Native { start: Instant::now(), trace, random, input: None };
    let name = file.rsplit('/').next().unwrap_or(file);
    let path = format!("/bin/{name}");

    let mut vfs = MemVfs::new();
    let place = |vfs: &mut MemVfs| {
        vfs.mkdir("/bin")?;
        vfs.mkdir("/tmp")?;
        let ino = vfs.open(&path, OpenOptions { create: true, ..Default::default() })?;
        vfs.write_at(ino, 0, &data)?;
        vfs.close(ino)
    };
    place(&mut vfs).map_err(|e| format!("{file}: cannot copy into the OS: {e:?}"))?;

    let mut argv = vec![path.as_str()];
    argv.extend(args);
    let env = ["PATH=/bin", "HOME=/", "LANG=C.UTF-8"];
    let mut p = Program::new(&data, &path, &argv, &env, &Config::default(), &mut host)
        .map_err(|e| format!("{file}: {e}"))?;
    let begin = Instant::now();
    let code = loop {
        match p.run(&mut vfs, &mut host, 10_000_000) {
            Event::Running => {}
            Event::NeedsInput => host.wait_for_input(),
            Event::Exited(code) => break code as u8,
            Event::Killed { signal, why } => {
                let _ = std::io::stdout().flush();
                eprintln!("workeros: {name}: {why}");
                break 128 + signal;
            }
        }
    };
    let _ = std::io::stdout().flush();
    if stats {
        let (n, t) = (p.cpu.executed, begin.elapsed().as_secs_f64());
        eprintln!(
            "workeros: {n} instructions in {t:.3} s ({:.0} million/s), {} KiB of memory",
            n as f64 / t / 1e6,
            p.mem.resident() / 1024
        );
    }
    Ok(ExitCode::from(code))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut args: &[&str] = &args.iter().map(String::as_str).collect::<Vec<_>>();
    if args == ["--version"] {
        println!("workeros {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if let ["run", rest @ ..] = args {
        args = rest;
        let (mut trace, mut stats) = (false, false);
        while let [flag, rest @ ..] = args {
            match *flag {
                "--trace" => trace = true,
                "--stats" => stats = true,
                _ => break,
            }
            args = rest;
        }
        if let [file, rest @ ..] = args {
            if !file.starts_with("--") {
                return run(file, rest, trace, stats).unwrap_or_else(|e| {
                    eprintln!("workeros: {e}");
                    ExitCode::from(126)
                });
            }
        }
    }
    eprintln!("{USAGE}");
    ExitCode::from(2)
}
