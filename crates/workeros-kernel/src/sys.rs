//! Linux arm64 system calls. `docs/syscalls.md` describes each one's limits.
//!
//! Rule: never report success for something that did not happen. A call or option
//! that is not supported returns an error.

use crate::errno::{Errno, SysResult};
use crate::mm::{page_up, Prot, PAGE};
use crate::program::{signal_name, Event, File, Host, Input, Program, MMAP_TOP, PID, SIGKILL, UID};
use crate::vfs::{path, FileType, MemVfs, Metadata, OpenOptions, Vfs};

/// How a syscall ends when it does not return a value.
enum Stop {
    Error(Errno),
    /// Run the same syscall again when there is input.
    Wait,
    End(Event),
}
impl From<Errno> for Stop {
    fn from(e: Errno) -> Self {
        Stop::Error(e)
    }
}
type Ret = Result<u64, Stop>;

struct Ctx<'a> {
    p: &'a mut Program,
    vfs: &'a mut MemVfs,
    host: &'a mut dyn Host,
}
type Args = [u64; 6];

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
    29 ioctl
    56 openat
    57 close
    62 lseek
    63 read
    64 write
    66 writev
    73 ppoll
    79 newfstatat
    80 fstat
    93 exit
    94 exit_group
    96 set_tid_address
    113 clock_gettime
    129 kill
    130 tkill
    131 tgkill
    132 sigaltstack
    134 rt_sigaction
    135 rt_sigprocmask
    160 uname
    172 getpid
    174 getuid
    175 geteuid
    176 getgid
    177 getegid
    178 gettid
    214 brk
    215 munmap
    222 mmap
    226 mprotect
    278 getrandom
}

/// Carry out the syscall the program just made. Returns an event if the program
/// cannot simply continue.
pub(crate) fn syscall(p: &mut Program, vfs: &mut MemVfs, host: &mut dyn Host) -> Option<Event> {
    let n = p.cpu.s.x[8];
    let a: Args = p.cpu.s.x[..6].try_into().unwrap();
    let r = dispatch(&mut Ctx { p, vfs, host }, n, &a);
    if host.tracing() {
        let name = SYSCALLS.iter().find(|s| s.0 == n).map_or("unknown", |s| s.1);
        let [a, b, c, d, e, f] = a;
        let call = format!("{name}#{n}({a:#x}, {b:#x}, {c:#x}, {d:#x}, {e:#x}, {f:#x})");
        match &r {
            Ok(v) => host.trace(format_args!("{call} = {v:#x}")),
            Err(Stop::Error(e)) => host.trace(format_args!("{call} = {e:?}")),
            Err(Stop::Wait) => host.trace(format_args!("{call} waits")),
            Err(Stop::End(_)) => host.trace(format_args!("{call}")),
        }
    }
    let value = match r {
        Ok(v) => v,
        Err(Stop::Error(e)) => -(e.raw() as i64) as u64,
        Err(Stop::Wait) => {
            p.cpu.s.pc -= 4;
            return Some(Event::NeedsInput);
        }
        Err(Stop::End(event)) => return Some(event),
    };
    p.cpu.s.x[0] = value;
    None
}

const PATH_MAX: usize = 4096;
/// The most one read or write moves, as on Linux.
const IO_MAX: u64 = 0x7fff_f000;
/// A bound on kernel buffers; larger requests complete partially.
const IO_CHUNK: u64 = 1 << 20;

impl Ctx<'_> {
    fn file(&mut self, fd: u64) -> SysResult<&mut File> {
        // Descriptors are 32-bit; the upper half of the register is ignored.
        let i = usize::try_from(fd as i32).map_err(|_| Errno::Badf)?;
        self.p.files.get_mut(i).and_then(|f| f.as_mut()).ok_or(Errno::Badf)
    }

    /// Resolve a path argument against a directory descriptor.
    fn path(&mut self, dirfd: u64, addr: u64) -> SysResult<String> {
        const AT_FDCWD: i32 = -100;
        let raw = self.p.mem.read_cstr(addr, PATH_MAX)?;
        let s = String::from_utf8(raw).map_err(|_| Errno::Inval)?;
        if s.is_empty() {
            return Err(Errno::Noent);
        }
        let base = if s.starts_with('/') {
            "/".to_string()
        } else if dirfd as i32 == AT_FDCWD {
            self.p.cwd.clone()
        } else {
            match self.file(dirfd)? {
                File::Node { path, dir: true, .. } => path.clone(),
                _ => return Err(Errno::Notdir),
            }
        };
        Ok(path::normalize(&base, &s))
    }
}

// ---- files ----

fn openat(c: &mut Ctx, a: &Args) -> Ret {
    let path = c.path(a[0], a[1])?;
    let flags = a[2] as u32;
    const CREAT: u32 = 0x40;
    const EXCL: u32 = 0x80;
    const TRUNC: u32 = 0x200;
    const APPEND: u32 = 0x400;
    const DIRECTORY: u32 = 0x4000;
    const NOFOLLOW: u32 = 0x8000;
    const O_PATH: u32 = 0x20_0000;
    const TMPFILE: u32 = 0x40_0000;
    if flags & (O_PATH | TMPFILE) != 0 {
        return Err(Errno::Notsup.into());
    }
    let (read, write) = match flags & 3 {
        0 => (true, false),
        1 => (false, true),
        2 => (true, true),
        _ => return Err(Errno::Inval.into()),
    };
    let fd = match c.p.files.iter().position(Option::is_none) {
        Some(i) => i,
        None if c.p.files.len() < c.p.max_files => c.p.files.len(),
        None => return Err(Errno::Mfile.into()),
    };
    if flags & NOFOLLOW != 0 && c.vfs.lstat(&path).is_ok_and(|m| m.file_type == FileType::Symlink) {
        return Err(Errno::Loop.into());
    }
    let dir = match c.vfs.stat(&path) {
        Ok(m) => m.file_type == FileType::Dir,
        Err(Errno::Noent) if flags & CREAT != 0 => false,
        Err(e) => return Err(e.into()),
    };
    if dir && (write || flags & CREAT != 0) {
        return Err(Errno::Isdir.into());
    }
    c.vfs.set_time(c.host.realtime() / 1_000_000);
    let ino = c.vfs.open(
        &path,
        OpenOptions {
            create: flags & CREAT != 0,
            exclusive: flags & EXCL != 0,
            truncate: flags & TRUNC != 0 && write,
            directory: flags & DIRECTORY != 0 || dir,
        },
    )?;
    let file = File::Node { ino, path, pos: 0, read, write, append: flags & APPEND != 0, dir };
    if fd == c.p.files.len() {
        c.p.files.push(Some(file));
    } else {
        c.p.files[fd] = Some(file);
    }
    Ok(fd as u64)
}

fn close(c: &mut Ctx, a: &Args) -> Ret {
    let file = c.file(a[0])?.clone();
    c.p.files[a[0] as u32 as usize] = None;
    if let File::Node { ino, .. } = file {
        c.vfs.close(ino)?;
    }
    Ok(0)
}

fn lseek(c: &mut Ctx, a: &Args) -> Ret {
    let File::Node { ino, pos, .. } = c.file(a[0])?.clone() else {
        return Err(Errno::Spipe.into());
    };
    let base = match a[2] as u32 {
        0 => 0,
        1 => pos,
        2 => c.vfs.size(ino)?,
        _ => return Err(Errno::Inval.into()),
    };
    let to = (base as i64).checked_add(a[1] as i64).filter(|v| *v >= 0).ok_or(Errno::Inval)? as u64;
    if let File::Node { pos, .. } = c.file(a[0])? {
        *pos = to;
    }
    Ok(to)
}

fn read(c: &mut Ctx, a: &Args) -> Ret {
    let len = a[2].min(IO_CHUNK) as usize;
    let data = match c.file(a[0])?.clone() {
        File::Output(_) => return Err(Errno::Badf.into()),
        File::Stdin if len == 0 => Vec::new(),
        File::Stdin => match c.host.input(len) {
            Input::Data(d) => d,
            Input::Eof => Vec::new(),
            Input::Pending => return Err(Stop::Wait),
        },
        File::Node { dir: true, .. } => return Err(Errno::Isdir.into()),
        File::Node { read: false, .. } => return Err(Errno::Badf.into()),
        File::Node { ino, pos, .. } => {
            let mut buf = vec![0; len];
            let n = c.vfs.read_at(ino, pos, &mut buf)?;
            buf.truncate(n);
            buf
        }
    };
    c.p.mem.write_bytes(a[1], &data)?;
    if let File::Node { pos, .. } = c.file(a[0])? {
        *pos += data.len() as u64;
    }
    Ok(data.len() as u64)
}

fn write_data(c: &mut Ctx, fd: u64, data: &[u8]) -> Ret {
    match c.file(fd)?.clone() {
        File::Stdin => Err(Errno::Badf.into()),
        File::Output(s) => {
            c.host.output(s, data);
            Ok(data.len() as u64)
        }
        File::Node { write: false, .. } => Err(Errno::Badf.into()),
        File::Node { ino, pos, append, .. } => {
            let at = if append { c.vfs.size(ino)? } else { pos };
            c.vfs.set_time(c.host.realtime() / 1_000_000);
            let n = c.vfs.write_at(ino, at, data)? as u64;
            if let File::Node { pos, .. } = c.file(fd)? {
                *pos = at + n;
            }
            Ok(n)
        }
    }
}

fn write(c: &mut Ctx, a: &Args) -> Ret {
    c.file(a[0])?;
    let data = c.p.mem.read_bytes(a[1], a[2].min(IO_CHUNK) as usize)?;
    write_data(c, a[0], &data)
}

fn writev(c: &mut Ctx, a: &Args) -> Ret {
    c.file(a[0])?;
    if a[2] > 1024 {
        return Err(Errno::Inval.into());
    }
    let mut data = Vec::new();
    let mut total = 0u64;
    for i in 0..a[2] {
        let at = a[1].wrapping_add(i * 16);
        let (base, len) = (c.p.mem.read_u64(at)?, c.p.mem.read_u64(at.wrapping_add(8))?);
        total = total.checked_add(len).filter(|t| *t <= IO_MAX).ok_or(Errno::Inval)?;
        let room = IO_CHUNK - data.len() as u64;
        data.extend(c.p.mem.read_bytes(base, len.min(room) as usize)?);
    }
    write_data(c, a[0], &data)
}

const S_IFIFO: u32 = 0o010000;

fn put_stat(c: &mut Ctx, at: u64, mode: u32, m: Option<Metadata>) -> Ret {
    let m = m.unwrap_or(Metadata { ino: 0, file_type: FileType::File, size: 0, mtime: 0, ctime: 0, btime: 0, nlink: 1 });
    let mut b = Vec::with_capacity(128);
    let mut put = |v: u64, n: usize| b.extend_from_slice(&v.to_le_bytes()[..n]);
    put(1, 8); // st_dev
    put(m.ino as u64 + 1, 8); // inode 0 looks like "none" to some programs
    put(mode as u64, 4);
    put(m.nlink as u64, 4);
    put(UID, 4);
    put(UID, 4);
    put(0, 8); // st_rdev
    put(0, 8);
    put(m.size, 8);
    put(PAGE, 4);
    put(0, 4);
    put(m.size.div_ceil(512), 8);
    // Access time is not tracked: report the modification time.
    for ms in [m.mtime, m.mtime, m.ctime] {
        put(ms / 1000, 8);
        put(ms % 1000 * 1_000_000, 8);
    }
    put(0, 8);
    c.p.mem.write_bytes(at, &b)?;
    Ok(0)
}

fn mode_of(m: &Metadata) -> u32 {
    match m.file_type {
        FileType::Dir => 0o040755,
        FileType::File => 0o100755,
        FileType::Symlink => 0o120777,
    }
}

fn fstat(c: &mut Ctx, a: &Args) -> Ret {
    match c.file(a[0])?.clone() {
        File::Node { ino, .. } => {
            let m = c.vfs.metadata_of(ino)?;
            put_stat(c, a[1], mode_of(&m), Some(m))
        }
        _ => put_stat(c, a[1], S_IFIFO | 0o600, None),
    }
}

fn newfstatat(c: &mut Ctx, a: &Args) -> Ret {
    const NOFOLLOW: u32 = 0x100;
    const NO_AUTOMOUNT: u32 = 0x800;
    const EMPTY_PATH: u32 = 0x1000;
    let flags = a[3] as u32;
    if flags & !(NOFOLLOW | NO_AUTOMOUNT | EMPTY_PATH) != 0 {
        return Err(Errno::Inval.into());
    }
    if flags & EMPTY_PATH != 0 && c.p.mem.read_cstr(a[1], PATH_MAX)?.is_empty() {
        return fstat(c, &[a[0], a[2], 0, 0, 0, 0]);
    }
    let path = c.path(a[0], a[1])?;
    let m = if flags & NOFOLLOW != 0 { c.vfs.lstat(&path)? } else { c.vfs.stat(&path)? };
    put_stat(c, a[2], mode_of(&m), Some(m))
}

fn ioctl(c: &mut Ctx, a: &Args) -> Ret {
    // Standard streams are byte streams, not terminals, until M2.
    c.file(a[0])?;
    Err(Errno::Notty.into())
}

fn ppoll(c: &mut Ctx, a: &Args) -> Ret {
    const IN: u16 = 1;
    const OUT: u16 = 4;
    const NVAL: u16 = 0x20;
    if a[1] > c.p.max_files as u64 {
        return Err(Errno::Inval.into());
    }
    let mut fds = c.p.mem.read_bytes(a[0], a[1] as usize * 8)?;
    let mut ready = 0;
    let mut waits_for_input = false;
    for e in fds.chunks_mut(8) {
        let fd = i32::from_le_bytes(e[..4].try_into().unwrap());
        let want = u16::from_le_bytes([e[4], e[5]]);
        let got = if fd < 0 {
            0
        } else {
            match c.file(fd as u64).cloned() {
                Err(_) => NVAL,
                Ok(File::Stdin) => {
                    waits_for_input |= want & IN != 0;
                    if c.host.input_ready() { want & IN } else { 0 }
                }
                Ok(File::Output(_)) => want & OUT,
                Ok(File::Node { .. }) => want & (IN | OUT),
            }
        };
        e[6..].copy_from_slice(&got.to_le_bytes());
        ready += (got != 0) as u64;
    }
    if ready == 0 {
        let forever = a[2] == 0;
        let zero = !forever && c.p.mem.read_u64(a[2])? == 0 && c.p.mem.read_u64(a[2].wrapping_add(8))? == 0;
        if forever && waits_for_input {
            return Err(Stop::Wait);
        }
        if !zero {
            // Timed waits need the M2 scheduler.
            return Err(Errno::Nosys.into());
        }
    }
    c.p.mem.write_bytes(a[0], &fds)?;
    Ok(ready)
}

// ---- memory ----

fn prot(v: u64) -> SysResult<Prot> {
    if v & !7 != 0 { Err(Errno::Inval) } else { Ok(Prot(v as u8)) }
}

fn mmap(c: &mut Ctx, a: &Args) -> Ret {
    const SHARED: u64 = 1;
    const PRIVATE: u64 = 2;
    const FIXED: u64 = 0x10;
    const ANONYMOUS: u64 = 0x20;
    const FIXED_NOREPLACE: u64 = 0x10_0000;
    let [addr, len, pr, flags, fd, off] = *a;
    let pr = prot(pr)?;
    let len = page_up(len).filter(|l| *l != 0).ok_or(Errno::Inval)?;
    let shared = match flags & 15 {
        PRIVATE => false,
        SHARED | 3 => true,
        _ => return Err(Errno::Inval.into()),
    };
    let data = if flags & ANONYMOUS != 0 {
        Vec::new()
    } else {
        if off % PAGE != 0 {
            return Err(Errno::Inval.into());
        }
        let File::Node { ino, read, dir: false, .. } = c.file(fd)?.clone() else {
            return Err(Errno::Nodev.into());
        };
        if !read {
            return Err(Errno::Acces.into());
        }
        if shared && pr.allows(Prot::WRITE) {
            return Err(Errno::Nodev.into());
        }
        // The file is copied now rather than paged in on demand.
        let n = c.vfs.size(ino)?.saturating_sub(off).min(len);
        let mut buf = vec![0; n as usize];
        let n = c.vfs.read_at(ino, off, &mut buf)?;
        buf.truncate(n);
        buf
    };
    let mem = &mut c.p.mem;
    let at = if flags & (FIXED | FIXED_NOREPLACE) != 0 {
        if flags & FIXED_NOREPLACE != 0 && !mem.is_free(addr, len) {
            return Err(Errno::Exist.into());
        }
        addr
    } else {
        let hint = addr & !(PAGE - 1);
        if hint >= 0x1_0000 && mem.is_free(hint, len) {
            hint
        } else {
            mem.find_free(len, MMAP_TOP).ok_or(Errno::Nomem)?
        }
    };
    mem.map(at, len, pr)?;
    mem.initialize(at, &data)?;
    Ok(at)
}

fn munmap(c: &mut Ctx, a: &Args) -> Ret {
    let len = page_up(a[1]).ok_or(Errno::Inval)?;
    c.p.mem.unmap(a[0], len)?;
    Ok(0)
}

fn mprotect(c: &mut Ctx, a: &Args) -> Ret {
    let len = page_up(a[1]).ok_or(Errno::Nomem)?;
    let pr = prot(a[2])?;
    if len == 0 && a[0].is_multiple_of(PAGE) {
        return Ok(0);
    }
    c.p.mem.protect(a[0], len, pr)?;
    Ok(0)
}

fn brk(c: &mut Ctx, a: &Args) -> Ret {
    let p = &mut c.p;
    let want = a[0];
    // A refused request returns the current break, which is how libc detects it.
    let (Some(old), Some(new)) = (page_up(p.brk), page_up(want)) else {
        return Ok(p.brk);
    };
    if want < p.brk_start {
        return Ok(p.brk);
    }
    let done = if new > old {
        if p.mem.is_free(old, new - old) { p.mem.map(old, new - old, Prot::RW) } else { Err(Errno::Nomem) }
    } else if new < old {
        p.mem.unmap(new, old - new)
    } else {
        Ok(())
    };
    if done.is_ok() {
        p.brk = want;
    }
    Ok(p.brk)
}

// ---- process and signals ----

fn exit(_: &mut Ctx, a: &Args) -> Ret {
    Err(Stop::End(Event::Exited(a[0] as i32 & 0xff)))
}
fn exit_group(c: &mut Ctx, a: &Args) -> Ret {
    exit(c, a)
}
fn getpid(_: &mut Ctx, _: &Args) -> Ret {
    Ok(PID)
}
fn gettid(_: &mut Ctx, _: &Args) -> Ret {
    Ok(PID)
}
fn set_tid_address(_: &mut Ctx, _: &Args) -> Ret {
    // The address matters only when a thread exits while others run (M2).
    Ok(PID)
}
fn getuid(_: &mut Ctx, _: &Args) -> Ret {
    Ok(UID)
}
fn geteuid(_: &mut Ctx, _: &Args) -> Ret {
    Ok(UID)
}
fn getgid(_: &mut Ctx, _: &Args) -> Ret {
    Ok(UID)
}
fn getegid(_: &mut Ctx, _: &Args) -> Ret {
    Ok(UID)
}

fn send(c: &mut Ctx, pid: u64, signal: u64) -> Ret {
    if pid as i32 != PID as i32 {
        return Err(Errno::Srch.into());
    }
    let n = signal as u32;
    if n == 0 {
        return Ok(0);
    }
    if n > 64 {
        return Err(Errno::Inval.into());
    }
    // SIGCHLD, SIGCONT, SIGURG and SIGWINCH do nothing by default.
    let ignored = matches!(n, 17 | 18 | 23 | 28);
    match c.p.handler(n as u8) {
        _ if n == SIGKILL as u32 => {}
        1 => return Ok(0),
        0 if ignored => return Ok(0),
        0 => {}
        _ => return Err(Errno::Nosys.into()), // running handlers is M2
    }
    let why = format!("{}: sent by the program itself", signal_name(n as u8));
    Err(Stop::End(Event::Killed { signal: n as u8, why }))
}
fn kill(c: &mut Ctx, a: &Args) -> Ret {
    send(c, a[0], a[1])
}
fn tkill(c: &mut Ctx, a: &Args) -> Ret {
    send(c, a[0], a[1])
}
fn tgkill(c: &mut Ctx, a: &Args) -> Ret {
    if a[0] as i32 != PID as i32 {
        return Err(Errno::Srch.into());
    }
    send(c, a[1], a[2])
}

fn rt_sigaction(c: &mut Ctx, a: &Args) -> Ret {
    const SIGSTOP: u64 = 19;
    let (n, new, old) = (a[0] as u32 as u64, a[1], a[2]);
    if !(1..=64).contains(&n) || a[3] != 8 {
        return Err(Errno::Inval.into());
    }
    if new != 0 && (n == SIGKILL as u64 || n == SIGSTOP) {
        return Err(Errno::Inval.into());
    }
    let action = if new != 0 { Some(c.p.mem.read_bytes(new, 32)?) } else { None };
    if old != 0 {
        let current = c.p.handlers[n as usize - 1];
        c.p.mem.write_bytes(old, &current)?;
    }
    if let Some(action) = action {
        c.p.handlers[n as usize - 1].copy_from_slice(&action);
    }
    Ok(0)
}

fn rt_sigprocmask(c: &mut Ctx, a: &Args) -> Ret {
    if a[3] != 8 {
        return Err(Errno::Inval.into());
    }
    let old = c.p.sigmask;
    if a[1] != 0 {
        let set = c.p.mem.read_u64(a[1])?;
        let mask = match a[0] as u32 {
            0 => old | set,
            1 => old & !set,
            2 => set,
            _ => return Err(Errno::Inval.into()),
        };
        // SIGKILL and SIGSTOP cannot be blocked.
        c.p.sigmask = mask & !(1 << 8 | 1 << 18);
    }
    if a[2] != 0 {
        c.p.mem.write_bytes(a[2], &old.to_le_bytes())?;
    }
    Ok(0)
}

fn sigaltstack(c: &mut Ctx, a: &Args) -> Ret {
    const DISABLE: u32 = 2;
    const MINSIGSTKSZ: u64 = 5120;
    let new = if a[0] != 0 { Some(c.p.mem.read_bytes(a[0], 24)?) } else { None };
    if a[1] != 0 {
        let mut old = c.p.altstack;
        if old[16..] == [0; 8] {
            old[8..12].copy_from_slice(&DISABLE.to_le_bytes());
        }
        c.p.mem.write_bytes(a[1], &old)?;
    }
    if let Some(mut new) = new {
        let flags = u32::from_le_bytes(new[8..12].try_into().unwrap());
        let size = u64::from_le_bytes(new[16..].try_into().unwrap());
        match flags {
            DISABLE => new.fill(0),
            0 if size >= MINSIGSTKSZ => {}
            0 => return Err(Errno::Nomem.into()),
            _ => return Err(Errno::Inval.into()),
        }
        c.p.altstack.copy_from_slice(&new);
    }
    Ok(0)
}

// ---- system ----

fn clock_gettime(c: &mut Ctx, a: &Args) -> Ret {
    let ns = match a[0] as u32 {
        0 | 5 => c.host.realtime(),
        1 | 4 | 6 | 7 => c.host.monotonic(),
        // CPU time: time since the start, as this is the only process.
        2 | 3 => c.host.monotonic() - c.p.started,
        _ => return Err(Errno::Inval.into()),
    };
    let mut b = [0; 16];
    b[..8].copy_from_slice(&(ns / 1_000_000_000).to_le_bytes());
    b[8..].copy_from_slice(&(ns % 1_000_000_000).to_le_bytes());
    c.p.mem.write_bytes(a[1], &b)?;
    Ok(0)
}

fn getrandom(c: &mut Ctx, a: &Args) -> Ret {
    if a[2] & !7 != 0 {
        return Err(Errno::Inval.into());
    }
    let mut buf = vec![0; a[1].min(IO_CHUNK) as usize];
    c.host.random(&mut buf);
    c.p.mem.write_bytes(a[0], &buf)?;
    Ok(buf.len() as u64)
}

fn uname(c: &mut Ctx, a: &Args) -> Ret {
    let mut b = Vec::with_capacity(390);
    for s in ["Linux", "workeros", concat!("6.1.0-workeros-", env!("CARGO_PKG_VERSION")), "#1", "aarch64", "(none)"] {
        b.extend_from_slice(s.as_bytes());
        b.resize(b.len().next_multiple_of(65), 0);
    }
    c.p.mem.write_bytes(a[0], &b)?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elf::tests::program;
    use crate::program::{Config, Stream};

    #[derive(Default)]
    struct TestHost {
        out: Vec<u8>,
        input: Option<Vec<u8>>,
    }
    impl Host for TestHost {
        fn realtime(&self) -> u64 {
            1_700_000_000_000_000_000
        }
        fn monotonic(&self) -> u64 {
            5
        }
        fn random(&mut self, buf: &mut [u8]) {
            buf.fill(7);
        }
        fn output(&mut self, _: Stream, data: &[u8]) {
            self.out.extend_from_slice(data);
        }
        fn input(&mut self, _: usize) -> Input {
            self.input.take().map_or(Input::Pending, Input::Data)
        }
        fn input_ready(&mut self) -> bool {
            self.input.is_some()
        }
    }

    const SVC: u32 = 0xd400_0001;
    /// `movz xR, #v`
    fn mov(r: u32, v: u32) -> u32 {
        0xd280_0000 | v << 5 | r
    }

    fn start(code: &[u32]) -> (Program, MemVfs, TestHost) {
        let mut h = TestHost::default();
        let p = Program::new(&program(code), "/bin/t", &["t", "arg"], &["A=1"], &Config::default(), &mut h).unwrap();
        (p, MemVfs::new(), h)
    }
    fn call(c: &mut Ctx, n: u64, a: &[u64]) -> Result<u64, Errno> {
        let mut args = [0; 6];
        args[..a.len()].copy_from_slice(a);
        match dispatch(c, n, &args) {
            Ok(v) => Ok(v),
            Err(Stop::Error(e)) => Err(e),
            Err(_) => panic!("call {n} ended the program"),
        }
    }

    #[test]
    fn echoes_input_then_exits() {
        // read(0, sp, 16); write(1, sp, x0); exit(3)
        let mov_x1_sp = 0x9100_03e1;
        let mov_x2_x0 = 0xaa00_03e2;
        let code = [
            mov(0, 0), mov_x1_sp, mov(2, 16), mov(8, 63), SVC, // read
            mov_x2_x0, mov(0, 1), mov(8, 64), SVC, // write
            mov(0, 3), mov(8, 94), SVC,
        ];
        let (mut p, mut vfs, mut h) = start(&code);
        assert_eq!(p.run(&mut vfs, &mut h, 1000), Event::NeedsInput);
        assert_eq!(p.run(&mut vfs, &mut h, 1000), Event::NeedsInput, "waits until there is input");
        h.input = Some(b"hello".to_vec());
        assert_eq!(p.run(&mut vfs, &mut h, 1000), Event::Exited(3));
        assert_eq!(h.out, b"hello");
    }

    #[test]
    fn initial_stack_has_arguments_and_auxv() {
        let (mut p, _, _) = start(&[SVC]);
        let sp = p.cpu.s.sp;
        assert_eq!(sp % 16, 0);
        let word = |p: &mut Program, i: u64| p.mem.read_u64(sp + i * 8).unwrap();
        assert_eq!(word(&mut p, 0), 2);
        let (arg1, env0) = (word(&mut p, 2), word(&mut p, 4));
        assert_eq!(p.mem.read_cstr(arg1, 9).unwrap(), b"arg");
        assert_eq!((word(&mut p, 3), word(&mut p, 5)), (0, 0));
        assert_eq!(p.mem.read_cstr(env0, 9).unwrap(), b"A=1");
        assert_eq!((word(&mut p, 6), word(&mut p, 7)), (3, 0x40_0040), "AT_PHDR comes first");
    }

    #[test]
    fn crashes_name_the_cause() {
        let ldr_x0_x31 = 0xf940_0000; // ldr x0, [x0] with x0 = 0
        let (mut p, mut vfs, mut h) = start(&[ldr_x0_x31]);
        match p.run(&mut vfs, &mut h, 10) {
            Event::Killed { signal: 11, why } => assert!(why.contains("read address 0x0"), "{why}"),
            e => panic!("{e:?}"),
        }
        let (mut p, mut vfs, mut h) = start(&[0]);
        assert!(matches!(p.run(&mut vfs, &mut h, 10), Event::Killed { signal: 4, .. }));
    }

    #[test]
    fn file_calls_and_their_errors() {
        let (mut p, mut vfs, mut h) = start(&[SVC]);
        let buf = p.cpu.s.sp - 8192;
        p.mem.write_bytes(buf, b"/f\0data").unwrap();
        let c = &mut Ctx { p: &mut p, vfs: &mut vfs, host: &mut h };
        let cwd = -100i64 as u64;
        assert_eq!(call(c, 56, &[cwd, buf, 0]), Err(Errno::Noent));
        assert_eq!(call(c, 56, &[cwd, buf, 0x42]), Ok(3));
        assert_eq!(call(c, 64, &[3, buf + 3, 4]), Ok(4));
        assert_eq!(call(c, 62, &[3, 1, 0]), Ok(1));
        assert_eq!(call(c, 63, &[3, buf + 100, 100]), Ok(3));
        assert_eq!(c.p.mem.read_bytes(buf + 100, 3).unwrap(), b"ata");
        assert_eq!(call(c, 80, &[3, buf + 200]), Ok(0));
        assert_eq!(c.p.mem.read_u64(buf + 248), Ok(4), "st_size");
        assert_eq!(call(c, 63, &[3, 0x10, 1]), Ok(0), "end of file touches no memory");
        assert_eq!(call(c, 64, &[1, 0x10, 1]), Err(Errno::Fault));
        assert_eq!(call(c, 57, &[3]), Ok(0));
        assert_eq!(call(c, 57, &[3]), Err(Errno::Badf));
        assert_eq!(call(c, 56, &[cwd, buf, 0]), Ok(3), "the lowest descriptor is reused");
        assert_eq!(call(c, 64, &[3, buf, 1]), Err(Errno::Badf), "opened read-only");
        assert_eq!(call(c, 9999, &[]), Err(Errno::Nosys));
    }

    #[test]
    fn memory_calls_and_their_errors() {
        let (mut p, mut vfs, mut h) = start(&[SVC]);
        let c = &mut Ctx { p: &mut p, vfs: &mut vfs, host: &mut h };
        let heap = call(c, 214, &[0]).unwrap();
        assert_eq!(call(c, 214, &[heap + 5000]), Ok(heap + 5000));
        c.p.mem.write_bytes(heap + 4990, &[1]).unwrap();
        assert_eq!(call(c, 214, &[heap - PAGE]), Ok(heap + 5000), "refused");
        let anon = [0, 10_000, 3, 0x22, u64::MAX, 0];
        let m = call(c, 222, &anon).unwrap();
        c.p.mem.write_bytes(m, &[1; 10_000]).unwrap();
        assert_eq!(call(c, 226, &[m, 4096, 1]), Ok(0));
        assert_eq!(c.p.mem.write_bytes(m, &[1]), Err(Errno::Fault));
        assert_eq!(call(c, 215, &[m, 10_000]), Ok(0));
        assert_eq!(c.p.mem.read_bytes(m, 1), Err(Errno::Fault));
        assert_eq!(call(c, 222, &[0, 0, 3, 0x22, 0, 0]), Err(Errno::Inval));
        assert_eq!(call(c, 222, &[0, u64::MAX - 8191, 3, 0x22, 0, 0]), Err(Errno::Nomem));
        assert_eq!(call(c, 226, &[m, 4096, 1]), Err(Errno::Nomem));
    }

    /// SPEC.md §6.1: the documented list and the code must agree.
    #[test]
    fn documentation_lists_exactly_these_calls() {
        let doc = include_str!("../../../docs/syscalls.md");
        let listed: Vec<(u64, &str)> = doc
            .lines()
            .filter_map(|l| {
                let mut cells = l.split('|').map(str::trim).skip(1);
                Some((cells.next()?.parse().ok()?, cells.next()?.trim_matches('`')))
            })
            .collect();
        assert_eq!(listed, SYSCALLS);
    }
}
