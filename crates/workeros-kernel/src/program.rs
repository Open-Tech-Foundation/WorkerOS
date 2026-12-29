//! One running program: its CPU, memory and open files.
//!
//! M1 runs a single process with a single thread. M2 adds `fork`, `execve`,
//! threads and signals on top of this, and replaces the older process code.

use crate::elf::{self, LoadError};
use crate::errno::{Errno, SysResult};
use crate::mm::{AddressSpace, Prot, PAGE};
use crate::sys;
use crate::vfs::{Ino, MemVfs, Vfs};
use workeros_cpu::{Access, BlockCache, Cpu, Exit};

/// What the kernel needs from whatever hosts it: a browser or the native runner.
pub trait Host {
    /// Nanoseconds since the Unix epoch.
    fn realtime(&self) -> u64;
    /// Nanoseconds from any fixed point; never goes backwards.
    fn monotonic(&self) -> u64;
    fn random(&mut self, buf: &mut [u8]);
    fn output(&mut self, stream: Stream, data: &[u8]);
    /// Take up to `max` bytes of input. Must not block.
    fn input(&mut self, max: usize) -> Input;
    /// Whether [`Host::input`] would return something other than `Pending`.
    fn input_ready(&mut self) -> bool;
    /// Called after every syscall, for tracing.
    fn trace(&mut self, _line: std::fmt::Arguments) {}
    fn tracing(&self) -> bool {
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Out,
    Err,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    Data(Vec<u8>),
    Eof,
    /// Nothing yet; try again later.
    Pending,
}

/// Why [`Program::run`] returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The time slice is over.
    Running,
    /// The program waits for input. Run it again when there is some.
    NeedsInput,
    Exited(i32),
    /// Ended by a signal, with a description for the user.
    Killed { signal: u8, why: String },
}

/// Limits and settings for a new program.
#[derive(Debug, Clone)]
pub struct Config {
    pub max_memory: u64,
    pub max_files: usize,
}
impl Default for Config {
    fn default() -> Self {
        Config { max_memory: 1 << 30, max_files: 1024 }
    }
}

pub(crate) const STACK_TOP: u64 = 0xffff_f000_0000;
pub(crate) const STACK_SIZE: u64 = 8 << 20;
/// Mappings without a fixed address go below this.
pub(crate) const MMAP_TOP: u64 = STACK_TOP - (1 << 30);

/// The process id until M2 brings a process table: always the first process.
pub(crate) const PID: u64 = 1;
pub(crate) const UID: u64 = 1000;

#[derive(Debug, Clone)]
pub(crate) enum File {
    Stdin,
    Output(Stream),
    /// A regular file or directory.
    Node { ino: Ino, path: String, pos: u64, read: bool, write: bool, append: bool, dir: bool },
}

pub struct Program {
    pub cpu: Cpu,
    pub mem: AddressSpace,
    pub(crate) cache: BlockCache,
    pub(crate) files: Vec<Option<File>>,
    pub(crate) max_files: usize,
    pub(crate) cwd: String,
    pub(crate) brk_start: u64,
    pub(crate) brk: u64,
    pub(crate) started: u64,
    /// `sigaction` structures as the program set them. Stored, not delivered.
    pub(crate) handlers: [[u8; 32]; 64],
    pub(crate) sigmask: u64,
    pub(crate) altstack: [u8; 24],
}

/// Signal numbers.
pub(crate) const SIGILL: u8 = 4;
pub(crate) const SIGTRAP: u8 = 5;
pub(crate) const SIGKILL: u8 = 9;
pub(crate) const SIGSEGV: u8 = 11;

pub(crate) fn signal_name(n: u8) -> String {
    const NAMES: [&str; 15] = [
        "SIGHUP", "SIGINT", "SIGQUIT", "SIGILL", "SIGTRAP", "SIGABRT", "SIGBUS", "SIGFPE", "SIGKILL", "SIGUSR1",
        "SIGSEGV", "SIGUSR2", "SIGPIPE", "SIGALRM", "SIGTERM",
    ];
    (n as usize).checked_sub(1).and_then(|i| NAMES.get(i)).map_or(format!("signal {n}"), |s| s.to_string())
}

impl Program {
    /// Load a program file and prepare its stack.
    pub fn new(
        file: &[u8],
        path: &str,
        argv: &[&str],
        env: &[&str],
        config: &Config,
        host: &mut dyn Host,
    ) -> Result<Program, LoadError> {
        let mut mem = AddressSpace::new(config.max_memory);
        let loaded = elf::load(file, &mut mem)?;
        mem.map(STACK_TOP - STACK_SIZE, STACK_SIZE, Prot::RW).map_err(LoadError::Memory)?;
        let mut random = [0; 16];
        host.random(&mut random);
        let sp = build_stack(&mut mem, &loaded, path, argv, env, random).map_err(LoadError::Memory)?;
        let mut cpu = Cpu::default();
        cpu.s.pc = loaded.entry;
        cpu.s.sp = sp;
        Ok(Program {
            cpu,
            mem,
            cache: BlockCache::default(),
            files: vec![Some(File::Stdin), Some(File::Output(Stream::Out)), Some(File::Output(Stream::Err))],
            max_files: config.max_files,
            cwd: "/".into(),
            brk_start: loaded.end,
            brk: loaded.end,
            started: host.monotonic(),
            handlers: [[0; 32]; 64],
            sigmask: 0,
            altstack: [0; 24],
        })
    }

    /// Run for about `budget` instructions, or until the program needs the host.
    pub fn run(&mut self, vfs: &mut MemVfs, host: &mut dyn Host, budget: u64) -> Event {
        let limit = self.cpu.executed + budget;
        while self.cpu.executed < limit {
            if self.mem.take_code_changed() {
                self.cache.clear();
            }
            match self.cpu.run(&mut self.mem, &mut self.cache, limit - self.cpu.executed) {
                Exit::Budget => {}
                Exit::Syscall => {
                    if let Some(event) = sys::syscall(self, vfs, host) {
                        if matches!(event, Event::Exited(_) | Event::Killed { .. }) {
                            self.close_all(vfs);
                        }
                        return event;
                    }
                }
                stop => {
                    let (signal, why) = self.describe(stop);
                    self.close_all(vfs);
                    return Event::Killed { signal, why };
                }
            }
        }
        Event::Running
    }

    fn close_all(&mut self, vfs: &mut MemVfs) {
        for f in self.files.drain(..).flatten() {
            if let File::Node { ino, .. } = f {
                let _ = vfs.close(ino);
            }
        }
    }

    fn describe(&self, stop: Exit) -> (u8, String) {
        let pc = self.cpu.s.pc;
        let (signal, what) = match stop {
            Exit::Undefined(i) => (SIGILL, format!("unknown instruction {i:08x}")),
            Exit::Break(n) => (SIGTRAP, format!("breakpoint {n:#x}")),
            Exit::Fault(_) if self.mem.out_of_memory() => (SIGKILL, "out of memory".into()),
            Exit::Fault(f) => {
                let verb = match f.access {
                    Access::Read => "read",
                    Access::Write => "write",
                    Access::Execute => "run code at",
                };
                (SIGSEGV, format!("cannot {verb} address {:#x}", f.addr))
            }
            Exit::Budget | Exit::Syscall => (SIGKILL, "internal error".into()),
        };
        let caught = self.handler(signal) > 1;
        let note = if caught { "; the program has a handler, but signals arrive in M2" } else { "" };
        (signal, format!("{}: {what} (pc {pc:#x}){note}", signal_name(signal)))
    }

    /// The handler address for a signal: 0 default, 1 ignore.
    pub(crate) fn handler(&self, signal: u8) -> u64 {
        let h = &self.handlers[signal as usize - 1];
        u64::from_le_bytes(h[..8].try_into().unwrap())
    }
}

/// Write arguments, environment and auxiliary vector. Returns the stack pointer.
fn build_stack(
    mem: &mut AddressSpace,
    l: &elf::Loaded,
    path: &str,
    argv: &[&str],
    env: &[&str],
    random: [u8; 16],
) -> SysResult<u64> {
    let mut at = STACK_TOP - 16;
    let floor = STACK_TOP - STACK_SIZE / 4;
    let mut put = |mem: &mut AddressSpace, s: &[u8]| -> SysResult<u64> {
        at -= s.len() as u64 + 1;
        if at < floor {
            return Err(Errno::Nomem);
        }
        mem.write_bytes(at, s)?;
        Ok(at)
    };
    let execfn = put(mem, path.as_bytes())?;
    let platform = put(mem, b"aarch64")?;
    let random = put(mem, &random)?;
    let mut words = vec![argv.len() as u64];
    for list in [argv, env] {
        for s in list {
            words.push(put(mem, s.as_bytes())?);
        }
        words.push(0);
    }
    const HWCAP_FP_ASIMD: u64 = 3;
    for (key, value) in [
        (3, l.phdr),
        (4, 56),
        (5, l.phnum),
        (6, PAGE),
        (7, 0), // AT_BASE: no dynamic loader
        (8, 0),
        (9, l.entry),
        (11, UID),
        (12, UID),
        (13, UID),
        (14, UID),
        (15, platform),
        (16, HWCAP_FP_ASIMD),
        (17, 100), // AT_CLKTCK
        (23, 0),   // AT_SECURE
        (25, random),
        (31, execfn),
        (0, 0),
    ] {
        words.extend([key, value]);
    }
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let sp = (at - bytes.len() as u64) & !15;
    if sp < floor {
        return Err(Errno::Nomem);
    }
    mem.write_bytes(sp, &bytes)?;
    Ok(sp)
}
