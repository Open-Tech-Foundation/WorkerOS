//! `workeros`: runs ARM64 programs on the WorkerOS kernel, without a browser.

use std::io::{IsTerminal, Read, Write};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use workeros_kernel::hash::sha256;
use workeros_kernel::tty::Winsize;
use workeros_kernel::vfs::Vfs;
use workeros_kernel::{Config, Event, Host, Input, Stream, System};

const USAGE: &str = "usage: workeros run [options] <program> [args]...
       workeros image <dir> <out>
       workeros --version

image turns a folder into files that a web server can offer to the browser build.

run:

  --root DIR   start with a copy of DIR as the file system; the program is then
               a path inside it
  --tty        give the program a terminal even if input is not one
  --no-tty     never give the program a terminal
  --trace      print every system call
  --stats      print instructions, time and memory at the end
  --slice N    instructions per turn, for testing the scheduler";

struct Native {
    start: Instant,
    trace: bool,
    /// The host's terminal is in raw mode, so lines need a carriage return.
    raw: bool,
    random: std::fs::File,
    reader: Option<Receiver<Vec<u8>>>,
    input: Option<Input>,
}

/// Read standard input on its own thread, so that timers keep working meanwhile.
fn read_stdin() -> Option<Receiver<Vec<u8>>> {
    let (send, receive) = std::sync::mpsc::sync_channel(4);
    let read = move || {
        let mut buf = vec![0; 65536];
        while let Ok(n @ 1..) = std::io::stdin().read(&mut buf) {
            if send.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    };
    // Without threads (WASI), `wait` reads directly.
    std::thread::Builder::new().spawn(read).ok().map(|_| receive)
}

impl Native {
    fn check_input(&mut self) {
        if self.input.is_none() {
            self.input = match self.reader.as_ref().map(Receiver::try_recv) {
                Some(Ok(d)) => Some(Input::Data(d)),
                Some(Err(TryRecvError::Disconnected)) => Some(Input::Eof),
                _ => None,
            };
        }
    }

    /// Wait for input or a time. Only called when every program waits.
    fn wait(&mut self, until: Option<u64>) {
        let _ = std::io::stdout().flush();
        let left = until.map(|t| Duration::from_nanos(t.saturating_sub(self.monotonic())));
        match (&self.reader, &self.input, left) {
            (Some(r), None, _) => {
                match r.recv_timeout(left.unwrap_or(Duration::from_secs(3600))) {
                    Ok(d) => self.input = Some(Input::Data(d)),
                    Err(RecvTimeoutError::Disconnected) => self.input = Some(Input::Eof),
                    Err(RecvTimeoutError::Timeout) => {}
                };
            }
            (_, _, Some(left)) => std::thread::sleep(left),
            (None, None, None) => {
                let mut buf = vec![0; 65536];
                let n = std::io::stdin().read(&mut buf).unwrap_or(0);
                buf.truncate(n);
                self.input = Some(if n == 0 { Input::Eof } else { Input::Data(buf) });
            }
            // Nothing can wake the programs any more; wait to be interrupted.
            (_, Some(_), None) => std::thread::sleep(Duration::from_secs(3600)),
        }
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
        self.check_input();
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
        self.check_input();
        self.input.is_some()
    }
    fn log(&mut self, line: std::fmt::Arguments) {
        let _ = std::io::stdout().flush();
        eprint!("[workeros] {line}{}", if self.raw { "\r\n" } else { "\n" });
    }
    fn tracing(&self) -> bool {
        self.trace
    }
}

fn stty(args: &[&str]) -> Option<String> {
    let out = Command::new("stty").args(args).stdin(Stdio::inherit()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Puts our own terminal in raw mode, and back when dropped.
struct RawMode(String);
impl RawMode {
    fn new() -> Option<Self> {
        let saved = stty(&["-g"])?;
        stty(&["raw", "-echo"])?;
        Some(RawMode(saved))
    }
}
impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = std::io::stdout().flush();
        stty(&[&self.0]);
    }
}

#[cfg(unix)]
fn mode_of(m: &std::fs::Metadata) -> u32 {
    std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o7777
}
#[cfg(not(unix))]
fn mode_of(_: &std::fs::Metadata) -> u32 {
    0o755
}

/// Copy a host folder into the OS.
fn copy_tree(s: &mut System, from: &Path, to: &str) -> Result<(), String> {
    let bad = |e: &dyn std::fmt::Debug| format!("{}: {e:?}", from.display());
    for entry in std::fs::read_dir(from).map_err(|e| bad(&e))? {
        let entry = entry.map_err(|e| bad(&e))?;
        let name = entry.file_name();
        let name = name.to_str().ok_or_else(|| bad(&"a file name is not UTF-8"))?;
        let (host, guest) = (entry.path(), format!("{to}/{name}"));
        let bad = |e: &dyn std::fmt::Debug| format!("{}: {e:?}", host.display());
        let meta = std::fs::symlink_metadata(&host).map_err(|e| bad(&e))?;
        if meta.is_symlink() {
            let target = std::fs::read_link(&host).map_err(|e| bad(&e))?;
            let target = target.to_str().ok_or_else(|| bad(&"a link target is not UTF-8"))?;
            s.vfs.symlink(target, &guest).map_err(|e| bad(&e))?;
        } else if meta.is_dir() {
            if s.vfs.stat(&guest).is_err() {
                let ino = s.vfs.mkdir(&guest).map_err(|e| bad(&e))?;
                s.vfs.set_mode(ino, mode_of(&meta)).map_err(|e| bad(&e))?;
            }
            copy_tree(s, &host, &guest)?;
        } else if meta.is_file() {
            let data = std::fs::read(&host).map_err(|e| bad(&e))?;
            s.install(&guest, &data, mode_of(&meta)).map_err(|e| bad(&e))?;
        }
    }
    Ok(())
}

#[derive(Default)]
struct Options {
    root: Option<String>,
    tty: Option<bool>,
    trace: bool,
    stats: bool,
    slice: Option<u64>,
}

fn run(file: &str, args: &[&str], o: &Options) -> Result<ExitCode, String> {
    let random = std::fs::File::open("/dev/urandom").map_err(|e| format!("/dev/urandom: {e}"))?;
    let ours = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let console = o.tty.unwrap_or(ours);
    let mut config = Config { console, ..Default::default() };
    config.slice = o.slice.unwrap_or(config.slice);
    let mut s = System::new(config);
    let path = match &o.root {
        Some(root) => {
            copy_tree(&mut s, Path::new(root), "")?;
            file.to_string()
        }
        None => {
            let data = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
            let path = format!("/bin/{}", file.rsplit('/').next().unwrap_or(file));
            s.install(&path, &data, 0o755).map_err(|e| format!("{file}: cannot copy into the OS: {e:?}"))?;
            path
        }
    };

    let mut argv = vec![path.as_str()];
    argv.extend(args);
    let mut env = vec!["PATH=/usr/local/bin:/usr/bin:/bin", "HOME=/", "LANG=C.UTF-8"];
    if console {
        env.push("TERM=xterm-256color");
    }
    let mut host = Native { start: Instant::now(), trace: o.trace, raw: false, random, reader: None, input: None };
    s.start(&path, &argv, &env, &mut host).map_err(|e| format!("{file}: {e}"))?;
    let raw = if console && ours { RawMode::new() } else { None };
    if raw.is_some() {
        host.raw = true;
        let size = stty(&["size"]).unwrap_or_default();
        if let Some((Ok(rows), Ok(cols))) = size.split_once(' ').map(|(r, c)| (r.parse(), c.parse())) {
            s.resize(Winsize { rows, cols });
        }
    }
    host.reader = read_stdin();

    let begin = Instant::now();
    let (code, why) = loop {
        match s.run(&mut host, 10_000_000) {
            Event::Running => {}
            Event::Idle { until } => host.wait(until),
            Event::Exited(code) => break (code as u8, None),
            Event::Killed { signal, why } => break (128 + signal, Some(why)),
        }
    };
    let _ = std::io::stdout().flush();
    drop(raw);
    if let Some(why) = why {
        eprintln!("workeros: {path}: {why}");
    }
    if o.stats {
        let (n, t) = (s.executed, begin.elapsed().as_secs_f64());
        let kib = s.memory_peak() / 1024;
        eprintln!(
            "workeros: {n} instructions in {t:.3} s ({:.0} million/s), {kib} KiB of memory at most",
            n as f64 / t / 1e6
        );
    }
    Ok(ExitCode::from(code))
}

/// How much data goes in one file of an image, before compression. Programs jump
/// around in their code, so larger pieces would load much that is never used.
const PIECE: usize = 256 << 10;

/// Write `index.bin` and the compressed pieces: see `packages/workeros/src/image.js`.
fn image(dir: &str, out: &str) -> Result<(), String> {
    let mut s = System::new(Config::default());
    let start = s.vfs.base();
    copy_tree(&mut s, Path::new(dir), "")?;
    let (layer, chunks) = s.vfs.layer(&start);
    // Chunks are stored in the order files use them, so that a file is in few pieces.
    let mut table = Vec::new();
    let mut pieces: Vec<(u32, Vec<u8>)> = Vec::new();
    for h in s.vfs.chunk_order(&chunks) {
        let bytes = s.vfs.chunk(&h).unwrap_or(&[]);
        table.extend(h);
        table.extend((bytes.len() as u32).to_le_bytes());
        match pieces.last_mut() {
            Some((n, data)) if data.len() + bytes.len() <= PIECE => {
                *n += 1;
                data.extend(bytes);
            }
            _ => pieces.push((1, bytes.to_vec())),
        }
    }
    let bad = |e: std::io::Error| format!("{out}: {e}");
    let folder = Path::new(out);
    std::fs::create_dir_all(folder).map_err(bad)?;

    // A piece is named by its contents, so browsers can keep it forever.
    let write = |(n, data): &(u32, Vec<u8>)| -> std::io::Result<(Vec<u8>, usize)> {
        let packed = gzip(data)?;
        let name = &sha256(&packed)[..16];
        let file: String = name.iter().map(|b| format!("{b:02x}")).collect();
        std::fs::write(folder.join(file + ".bin"), &packed)?;
        Ok(([name, &n.to_le_bytes()].concat(), packed.len()))
    };
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let share = pieces.len().div_ceil(threads).max(1);
    let written: Vec<_> = std::thread::scope(|scope| {
        let jobs: Vec<_> =
            pieces.chunks(share).map(|c| scope.spawn(move || c.iter().map(write).collect::<Vec<_>>())).collect();
        jobs.into_iter().flat_map(|j| j.join().expect("no panic")).collect()
    });
    let (mut list, mut size) = (Vec::new(), 0);
    for w in written {
        let (entry, n) = w.map_err(bad)?;
        list.extend(entry);
        size += n;
    }
    let mut index = Vec::new();
    for part in [&layer, &table, &list] {
        index.extend((part.len() as u32).to_le_bytes());
        index.extend(part);
    }
    let index = [b"WOI2".to_vec(), gzip(&index).map_err(bad)?].concat();
    std::fs::write(folder.join("index.bin"), &index).map_err(bad)?;
    let full: usize = pieces.iter().map(|p| p.1.len()).sum();
    println!("{out}: index {} KiB, {} pieces, {} KiB ({} KiB unpacked)", index.len() / 1024, pieces.len(), size / 1024, full / 1024);
    Ok(())
}

fn gzip(data: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut w = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    w.write_all(data)?;
    w.finish()
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut args: &[&str] = &args.iter().map(String::as_str).collect::<Vec<_>>();
    if args == ["--version"] {
        println!("workeros {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if let ["image", dir, out] = args {
        return image(dir, out).map_or_else(
            |e| {
                eprintln!("workeros: {e}");
                ExitCode::FAILURE
            },
            |()| ExitCode::SUCCESS,
        );
    }
    if let ["run", rest @ ..] = args {
        args = rest;
        let mut o = Options::default();
        loop {
            args = match args {
                ["--trace", rest @ ..] => {
                    o.trace = true;
                    rest
                }
                ["--stats", rest @ ..] => {
                    o.stats = true;
                    rest
                }
                [flag @ ("--tty" | "--no-tty"), rest @ ..] => {
                    o.tty = Some(*flag == "--tty");
                    rest
                }
                ["--root", dir, rest @ ..] => {
                    o.root = Some(dir.to_string());
                    rest
                }
                ["--slice", n, rest @ ..] if n.parse::<u64>().is_ok_and(|n| n > 0) => {
                    o.slice = n.parse().ok();
                    rest
                }
                _ => break,
            }
        }
        if let [file, rest @ ..] = args {
            if !file.starts_with("--") {
                return run(file, rest, &o).unwrap_or_else(|e| {
                    eprintln!("workeros: {e}");
                    ExitCode::from(126)
                });
            }
        }
    }
    eprintln!("{USAGE}");
    ExitCode::from(2)
}
