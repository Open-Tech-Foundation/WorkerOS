//! Linux arm64 system calls. `docs/syscalls.md` describes each one's limits.
//!
//! Rule: never report success for something that did not happen. A call or option
//! that is not supported returns an error.

mod files;
mod memory;
mod signals;
mod tasks;
#[cfg(test)]
mod tests;
mod waiting;

use crate::errno::{Errno, SysResult};
use crate::file::{Chan, OpenFile};
use crate::hash::Hash;
use crate::host::Host;
use crate::mm::Memory;
use crate::system::{Process, Stop, System, Thread};
use crate::vfs::Vfs;
use files::*;
use memory::*;
use signals::*;
use std::rc::Rc;
use tasks::*;
use waiting::*;

type Ret = Result<u64, Stop>;
type Args = [u64; 6];

/// Everything a call works on: the system, and the thread that made the call.
struct Ctx<'a> {
    s: &'a mut System,
    t: &'a mut Thread,
    host: &'a mut dyn Host,
}

impl Ctx<'_> {
    fn p(&mut self) -> &mut Process {
        self.s.procs.get_mut(&self.t.pid).expect("the running process exists")
    }
    fn mem(&mut self) -> Memory<'_> {
        self.s.memory(self.t.pid)
    }
    fn file(&mut self, fd: u64) -> SysResult<Rc<OpenFile>> {
        self.p().files.get(fd).cloned()
    }
    /// Wait until file contents are loaded.
    fn load(&mut self, missing: Vec<Hash>) -> Result<(), Stop> {
        if self.s.want(missing)? { Err(Stop::Wait(vec![Chan::Storage])) } else { Ok(()) }
    }
    /// Milliseconds since the epoch, for file times.
    fn stamp(&mut self) {
        self.s.vfs.set_time(self.host.realtime() / 1_000_000);
    }
}

macro_rules! syscalls {
    ($($n:literal $name:ident)*) => {
        /// Every supported call: number and name.
        pub const SYSCALLS: &[(u64, &str)] = &[$(($n, stringify!($name))),*];
        fn dispatch(c: &mut Ctx, n: u64, a: &Args) -> Ret {
            match n {
                $($n => $name(c, a),)*
                _ => Err(Errno::Nosys.into()),
            }
        }
    };
}
syscalls! {
    17 getcwd
    19 eventfd2
    20 epoll_create1
    21 epoll_ctl
    22 epoll_pwait
    23 dup
    24 dup3
    25 fcntl
    29 ioctl
    34 mkdirat
    35 unlinkat
    36 symlinkat
    37 linkat
    38 renameat
    45 truncate
    46 ftruncate
    48 faccessat
    49 chdir
    50 fchdir
    52 fchmod
    53 fchmodat
    54 fchownat
    55 fchown
    56 openat
    57 close
    59 pipe2
    61 getdents64
    62 lseek
    63 read
    64 write
    65 readv
    66 writev
    67 pread64
    68 pwrite64
    72 pselect6
    73 ppoll
    78 readlinkat
    79 newfstatat
    80 fstat
    82 fsync
    83 fdatasync
    88 utimensat
    93 exit
    94 exit_group
    95 waitid
    96 set_tid_address
    98 futex
    101 nanosleep
    113 clock_gettime
    114 clock_getres
    115 clock_nanosleep
    123 sched_getaffinity
    124 sched_yield
    129 kill
    130 tkill
    131 tgkill
    132 sigaltstack
    133 rt_sigsuspend
    134 rt_sigaction
    135 rt_sigprocmask
    136 rt_sigpending
    139 rt_sigreturn
    153 times
    154 setpgid
    155 getpgid
    156 getsid
    157 setsid
    160 uname
    165 getrusage
    166 umask
    169 gettimeofday
    172 getpid
    173 getppid
    174 getuid
    175 geteuid
    176 getgid
    177 getegid
    178 gettid
    214 brk
    215 munmap
    220 clone
    221 execve
    222 mmap
    226 mprotect
    233 madvise
    260 wait4
    261 prlimit64
    276 renameat2
    278 getrandom
    291 statx
    439 faccessat2
}

/// Carry out the call the thread just made.
pub(crate) fn syscall(s: &mut System, t: &mut Thread, host: &mut dyn Host) -> Ret {
    let n = t.cpu.s.x[8];
    let a: Args = t.cpu.s.x[..6].try_into().unwrap();
    let tid = t.tid;
    let r = dispatch(&mut Ctx { s, t, host }, n, &a);
    if host.tracing() {
        let name = SYSCALLS.iter().find(|s| s.0 == n).map_or("unknown", |s| s.1);
        let [a, b, c, d, e, f] = a;
        let call = format!("[{tid}] {name}#{n}({a:#x}, {b:#x}, {c:#x}, {d:#x}, {e:#x}, {f:#x})");
        match &r {
            Ok(v) => host.log(format_args!("{call} = {v:#x}")),
            Err(Stop::Error(e)) => host.log(format_args!("{call} = {e:?}")),
            Err(Stop::Wait(_) | Stop::WaitWord(..)) => host.log(format_args!("{call} waits")),
            Err(_) => host.log(format_args!("{call}")),
        }
    }
    r
}

const PATH_MAX: usize = 4096;
/// The most one read or write moves, as on Linux.
const IO_MAX: u64 = 0x7fff_f000;
/// A bound on kernel buffers; larger requests complete partially.
const IO_CHUNK: u64 = 1 << 20;

pub(crate) fn timespec(ns: u64) -> [u8; 16] {
    let mut b = [0; 16];
    b[..8].copy_from_slice(&(ns / 1_000_000_000).to_le_bytes());
    b[8..].copy_from_slice(&(ns % 1_000_000_000).to_le_bytes());
    b
}

fn read_timespec(c: &mut Ctx, at: u64) -> SysResult<u64> {
    let mut m = c.mem();
    let (s, ns) = (m.read_u64(at)?, m.read_u64(at.wrapping_add(8))?);
    if s as i64 >= 0 && ns < 1_000_000_000 {
        Ok(s.saturating_mul(1_000_000_000).saturating_add(ns))
    } else {
        Err(Errno::Inval)
    }
}
