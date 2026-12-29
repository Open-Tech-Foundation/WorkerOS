//! Files, directories, pipes and terminals.

use super::*;
use crate::file::*;
use crate::mm::PAGE;
use crate::signal::{self, Info};
use crate::system::{DEVICES, UID};
use crate::tty::{Termios, TtyRead, Winsize};
use crate::vfs::{path, FileType, Metadata, OpenOptions, Vfs};
use std::cell::{Cell, RefCell};

const AT_FDCWD: i32 = -100;
const AT_NOFOLLOW: u64 = 0x100;
const AT_REMOVEDIR: u64 = 0x200;
const AT_FOLLOW: u64 = 0x400;
const AT_NO_AUTOMOUNT: u64 = 0x800;
const AT_EMPTY_PATH: u64 = 0x1000;

impl Ctx<'_> {
    pub(super) fn text(&mut self, addr: u64) -> SysResult<String> {
        let raw = self.mem().read_cstr(addr, PATH_MAX)?;
        String::from_utf8(raw).map_err(|_| Errno::Inval)
    }

    /// Resolve a path argument against a directory descriptor.
    pub(super) fn path(&mut self, dirfd: u64, addr: u64) -> SysResult<String> {
        let s = self.text(addr)?;
        self.path_of(dirfd, &s)
    }

    fn path_of(&mut self, dirfd: u64, s: &str) -> SysResult<String> {
        if s.is_empty() {
            return Err(Errno::Noent);
        }
        let base = if s.starts_with('/') {
            "/".to_string()
        } else if dirfd as i32 == AT_FDCWD {
            self.p().cwd.clone()
        } else {
            let f = self.file(dirfd)?;
            match f.kind {
                Kind::Dir(..) => f.path.clone(),
                _ => return Err(Errno::Notdir),
            }
        };
        // `..` means the parent of the real directory, so links before it count.
        let mut full = base;
        for part in s.split('/').filter(|p| !p.is_empty() && *p != ".") {
            if part == ".." {
                let real = self.s.vfs.realpath(&full)?;
                if self.s.vfs.stat(&real)?.file_type != FileType::Dir {
                    return Err(Errno::Notdir);
                }
                full = path::normalize(&real, "..");
            } else {
                full = path::normalize(&full, part);
            }
        }
        if s.ends_with('/') && self.s.vfs.stat(&full).is_ok_and(|m| m.file_type != FileType::Dir) {
            return Err(Errno::Notdir);
        }
        Ok(full)
    }

    /// Where a path leads, if it exists: special files are known by name.
    fn real(&mut self, path: &str) -> String {
        match path {
            "/proc/self/exe" => return self.p().exe.clone(),
            "/proc/self/cwd" => return self.p().cwd.clone(),
            _ => {}
        }
        self.s.vfs.realpath(path).unwrap_or_else(|_| path.to_string())
    }

    /// Names for our own descriptors: `/dev/stdin`, `/dev/fd/3`, `/proc/self/fd/3`.
    fn own_fd(&mut self, path: &str) -> Option<SysResult<Rc<OpenFile>>> {
        let fd = match path {
            "/dev/stdin" => 0,
            "/dev/stdout" => 1,
            "/dev/stderr" => 2,
            _ => {
                let n = path.strip_prefix("/dev/fd/").or_else(|| path.strip_prefix("/proc/self/fd/"))?;
                n.parse::<i32>().ok()? as u64
            }
        };
        Some(self.file(fd).map_err(|_| Errno::Noent))
    }

    pub(super) fn install(&mut self, f: Rc<OpenFile>, cloexec: bool) -> SysResult<u64> {
        let p = self.p();
        match p.files.next(0, p.max_files) {
            Ok(fd) => {
                p.files.put(fd, f, cloexec);
                Ok(fd as u64)
            }
            Err(e) => {
                self.s.release_file(f);
                Err(e)
            }
        }
    }
}

// ---- opening and closing ----

pub(super) fn openat(c: &mut Ctx, a: &Args) -> Ret {
    let path = c.path(a[0], a[1])?;
    let flags = a[2] as u32;
    if flags & O_PATH != 0 || flags & O_TMPFILE != 0 || flags & 3 == 3 {
        return Err(if flags & 3 == 3 { Errno::Inval } else { Errno::Notsup }.into());
    }
    let cloexec = flags & O_CLOEXEC != 0;
    let kept = flags & (3 | O_APPEND | O_NONBLOCK);
    let real = c.real(&path);
    if let Some(f) = c.own_fd(&real) {
        return Ok(c.install(f?, cloexec)?);
    }
    let path = if path.starts_with("/proc/self/") { real.clone() } else { path };
    if let Some(text) = proc::text(c, &real) {
        if flags & 3 != 0 {
            return Err(Errno::Acces.into());
        }
        return Ok(c.install(OpenFile::new(Kind::Text(text.into_bytes()), &path, kept), cloexec)?);
    }
    if let Some(kind) = device(c, &real, flags)? {
        let f = OpenFile::new(kind, &path, kept);
        return Ok(c.install(f, cloexec)?);
    }
    // Check for a free descriptor first, so that failing creates nothing.
    let p = c.p();
    p.files.next(0, p.max_files)?;
    let (umask, write) = (p.umask, flags & 3 != 0);
    if flags & O_NOFOLLOW != 0 && c.s.vfs.lstat(&path).is_ok_and(|m| m.file_type == FileType::Symlink) {
        return Err(Errno::Loop.into());
    }
    let found = match c.s.vfs.stat(&path) {
        Ok(m) => Some(m),
        Err(Errno::Noent) if flags & O_CREAT != 0 => None,
        Err(e) => return Err(e.into()),
    };
    let dir = found.is_some_and(|m| m.file_type == FileType::Dir);
    if dir && (write || flags & O_CREAT != 0) {
        return Err(Errno::Isdir.into());
    }
    if write && found.is_some_and(|m| m.mode & 0o222 == 0) {
        return Err(Errno::Acces.into());
    }
    c.stamp();
    let ino = c.s.vfs.open(
        &path,
        OpenOptions {
            create: flags & O_CREAT != 0,
            exclusive: flags & O_EXCL != 0,
            truncate: flags & O_TRUNC != 0 && write,
            directory: flags & O_DIRECTORY != 0 || dir,
        },
    )?;
    if found.is_none() {
        c.s.vfs.set_mode(ino, a[3] as u32 & !umask)?;
    }
    let kind = if dir { Kind::Dir(ino, RefCell::default()) } else { Kind::File(ino) };
    Ok(c.install(OpenFile::new(kind, &path, kept), cloexec)?)
}

/// What opening a device path gives, if it is one.
fn device(c: &mut Ctx, path: &str, flags: u32) -> SysResult<Option<Kind>> {
    let Some(name) = path.strip_prefix("/dev/") else { return Ok(None) };
    Ok(Some(match name {
        "null" => Kind::Null,
        "zero" => Kind::Zero,
        "full" => Kind::Full,
        "random" | "urandom" => Kind::Random,
        "tty" => Kind::Terminal(c.p().terminal.clone().ok_or(Errno::Nxio)?),
        "ptmx" => Kind::Master(c.s.new_terminal()),
        _ => {
            let Some(id) = name.strip_prefix("pts/").and_then(|n| n.parse::<u32>().ok()) else { return Ok(None) };
            let t = c.s.terminals.get(&id).cloned().ok_or(Errno::Noent)?;
            // A session leader without a terminal gets the first one it opens.
            let pid = c.t.pid;
            let p = c.p();
            if flags & O_NOCTTY == 0 && p.sid == pid && p.terminal.is_none() && t.session.get() == 0 {
                p.terminal = Some(t.clone());
                t.session.set(pid);
                t.foreground.set(p.pgid);
            }
            Kind::Terminal(t)
        }
    }))
}

pub(super) fn close(c: &mut Ctx, a: &Args) -> Ret {
    let f = c.p().files.take(a[0])?;
    c.s.close_for(c.t.pid, f);
    Ok(0)
}

pub(super) fn close_range(c: &mut Ctx, a: &Args) -> Ret {
    const CLOEXEC: u32 = 4;
    let (first, last, flags) = (a[0] as u32, a[1] as u32, a[2] as u32);
    if first > last || flags & !CLOEXEC != 0 {
        return Err(Errno::Inval.into());
    }
    let end = (last as u64 + 1).min(c.p().files.count() as u64);
    for fd in first as u64..end {
        if flags & CLOEXEC != 0 {
            let _ = c.p().files.set_cloexec(fd, true); // gaps are fine
        } else if let Ok(f) = c.p().files.take(fd) {
            c.s.close_for(c.t.pid, f);
        }
    }
    Ok(0)
}

pub(super) fn dup(c: &mut Ctx, a: &Args) -> Ret {
    let f = c.file(a[0])?;
    Ok(c.install(f, false)?)
}

pub(super) fn dup3(c: &mut Ctx, a: &Args) -> Ret {
    let f = c.file(a[0])?;
    if a[0] as i32 == a[1] as i32 || a[2] as u32 & !O_CLOEXEC != 0 {
        return Err(Errno::Inval.into());
    }
    let p = c.p();
    let to = usize::try_from(a[1] as i32).ok().filter(|n| *n < p.max_files).ok_or(Errno::Badf)?;
    if let Some(old) = p.files.put(to, f, a[2] as u32 & O_CLOEXEC != 0) {
        c.s.close_for(c.t.pid, old);
    }
    Ok(to as u64)
}

pub(super) fn fcntl(c: &mut Ctx, a: &Args) -> Ret {
    let f = c.file(a[0])?;
    let p = c.p();
    match a[1] as u32 {
        cmd @ (0 | 1030) => {
            let from = usize::try_from(a[2] as i32).ok().filter(|n| *n < p.max_files).ok_or(Errno::Inval)?;
            let fd = p.files.next(from, p.max_files)?;
            p.files.put(fd, f, cmd == 1030);
            Ok(fd as u64)
        }
        1 => Ok(p.files.cloexec(a[0])? as u64),
        2 => {
            p.files.set_cloexec(a[0], a[2] & 1 != 0)?;
            Ok(0)
        }
        // Linux adds O_LARGEFILE to everything opened by a 64-bit program.
        3 => Ok((f.flags.get() | 0x2_0000) as u64),
        4 => {
            const CHANGEABLE: u32 = O_APPEND | O_NONBLOCK;
            f.flags.set(f.flags.get() & !CHANGEABLE | a[2] as u32 & CHANGEABLE);
            Ok(0)
        }
        1032 if matches!(f.kind, Kind::PipeRead(_) | Kind::PipeWrite(_)) => Ok(PIPE_CAPACITY as u64),
        cmd => record_lock(c, &f, cmd, a[2]),
    }
}

pub(super) fn pipe2(c: &mut Ctx, a: &Args) -> Ret {
    let flags = a[1] as u32;
    if flags & !(O_CLOEXEC | O_NONBLOCK) != 0 {
        return Err(Errno::Inval.into());
    }
    let pipe = c.s.new_pipe();
    let cloexec = flags & O_CLOEXEC != 0;
    let r = OpenFile::new(Kind::PipeRead(pipe.clone()), "pipe:", flags & O_NONBLOCK);
    let w = OpenFile::new(Kind::PipeWrite(pipe), "pipe:", flags & O_NONBLOCK | O_WRONLY);
    install_two(c, r, w, cloexec, a[0])
}

/// Give the program two connected files, and write their numbers to `at`.
pub(super) fn install_two(c: &mut Ctx, r: Rc<OpenFile>, w: Rc<OpenFile>, cloexec: bool, at: u64) -> Ret {
    let (r, w) = match c.install(r, cloexec) {
        Ok(r) => (r, c.install(w, cloexec)),
        Err(e) => {
            c.s.release_file(w);
            return Err(e.into());
        }
    };
    let done = w.and_then(|w| {
        let stored = c.mem().write_bytes(at, &(r | w << 32).to_le_bytes());
        if stored.is_err() {
            close(c, &[w, 0, 0, 0, 0, 0]).ok();
        }
        stored
    });
    if let Err(e) = done {
        close(c, &[r, 0, 0, 0, 0, 0]).ok();
        return Err(e.into());
    }
    Ok(0)
}

// ---- reading and writing ----

/// End a call that cannot continue now: an error, or a wait.
fn not_ready(f: &OpenFile) -> Stop {
    if f.nonblocking() {
        return Errno::Again.into();
    }
    let mut chans = Vec::new();
    f.channels(&mut chans);
    Stop::Wait(chans)
}

/// Apply job control to a program that uses its terminal from the background.
fn foreground_only(c: &mut Ctx, t: &Terminal, n: u8) -> Result<(), Stop> {
    let blocked = c.t.mask & signal::bit(n) != 0;
    let p = c.p();
    let (sid, pgid) = (p.sid, p.pgid);
    let own = p.terminal.as_ref().is_some_and(|own| own.id == t.id) && t.session.get() == sid;
    if !own || t.foreground.get() == pgid || t.foreground.get() == 0 {
        return Ok(());
    }
    let ignored = p.actions[n as usize - 1].handler == 1;
    if ignored || blocked {
        // Output is allowed then; input is not.
        return if n == signal::SIGTTIN { Err(Errno::Io.into()) } else { Ok(()) };
    }
    let orphaned = p.ppid == 0;
    if orphaned {
        return Err(Errno::Io.into());
    }
    c.s.signal_group(pgid, n, Info { code: 0x80, ..Default::default() });
    // The signal stops us before the call is repeated.
    Err(Stop::Wait(vec![Chan::Tty(t.id)]))
}

/// Read up to `len` bytes. `at` reads from a position without moving.
pub(super) fn read_data(c: &mut Ctx, f: &Rc<OpenFile>, len: usize, at: Option<u64>) -> Result<Vec<u8>, Stop> {
    if !f.can_read() {
        return Err(Errno::Badf.into());
    }
    if at.is_some() && !matches!(f.kind, Kind::File(_) | Kind::Text(_) | Kind::Dir(..) | Kind::Null | Kind::Zero | Kind::Full | Kind::Random) {
        return Err(Errno::Spipe.into());
    }
    let mut buf = Vec::new();
    match &f.kind {
        Kind::HostOutput(_) | Kind::PipeWrite(_) => return Err(Errno::Badf.into()),
        Kind::Dir(..) => return Err(Errno::Isdir.into()),
        Kind::Epoll(_) => return Err(Errno::Inval.into()),
        Kind::Event(e) => {
            if len < 8 {
                return Err(Errno::Inval.into());
            }
            let v = e.value.get();
            if v == 0 {
                return Err(not_ready(f));
            }
            let take = if e.semaphore { 1 } else { v };
            e.value.set(v - take);
            e.changes.set(e.changes.get() + 1);
            c.s.wake(Chan::Event(e.id));
            buf = take.to_le_bytes().to_vec();
        }
        Kind::Timer(t) => {
            if len < 8 {
                return Err(Errno::Inval.into());
            }
            let n = t.count.take();
            if n == 0 {
                return Err(not_ready(f));
            }
            t.changes.set(t.changes.get() + 1);
            buf = n.to_le_bytes().to_vec();
        }
        Kind::Watcher(w) => buf = read_events(w, len)?.ok_or_else(|| not_ready(f))?,
        _ if len == 0 => {}
        Kind::HostInput => match c.host.input(len) {
            Input::Data(d) => buf = d,
            Input::Eof => {}
            Input::Pending => return Err(not_ready(f)),
        },
        Kind::File(ino) => {
            let from = at.unwrap_or(f.pos.get());
            c.s.write_back(*ino);
            c.load(c.s.vfs.missing_for_read(*ino, from, len as u64))?;
            buf = vec![0; len];
            let n = c.s.vfs.read_at(*ino, from, &mut buf)?;
            buf.truncate(n);
            if at.is_none() {
                f.pos.set(f.pos.get() + n as u64);
            }
        }
        Kind::Text(text) => {
            let from = at.unwrap_or(f.pos.get()).min(text.len() as u64) as usize;
            buf = text[from..text.len().min(from.saturating_add(len))].to_vec();
            if at.is_none() {
                f.pos.set((from + buf.len()) as u64);
            }
        }
        Kind::Socket(Socket { no_read, .. }) if no_read.get() => {}
        Kind::PipeRead(p) | Kind::Socket(Socket { rx: p, .. }) => {
            let mut data = p.data.borrow_mut();
            if data.is_empty() {
                return if p.writers.get() == 0 { Ok(buf) } else { Err(not_ready(f)) };
            }
            let n = len.min(data.len());
            buf = data.drain(..n).collect();
            p.changes.set(p.changes.get() + 1);
            c.s.wake(Chan::Pipe(p.id));
        }
        Kind::Terminal(t) => {
            foreground_only(c, t, signal::SIGTTIN)?;
            let r = t.tty.borrow_mut().read(len);
            match r {
                TtyRead::Data(d) => buf = d,
                TtyRead::Eof => {}
                TtyRead::WouldBlock if t.master.is_some() && t.masters.get() == 0 => {}
                TtyRead::WouldBlock => {
                    let limit = t.tty.borrow().termios.read_timeout();
                    if limit.is_some_and(|ns| expired(c, ns)) {
                        return Ok(buf);
                    }
                    return Err(not_ready(f));
                }
            }
        }
        Kind::Master(t) => {
            let mut out = t.master.as_ref().ok_or(Errno::Io)?.borrow_mut();
            if out.is_empty() {
                let hung = t.used.get() && t.slaves.get() == 0;
                return Err(if hung { Errno::Io.into() } else { not_ready(f) });
            }
            let n = len.min(out.len());
            buf = out.drain(..n).collect();
        }
        Kind::Null => {}
        Kind::Zero | Kind::Full => buf = vec![0; len],
        Kind::Random => {
            buf = vec![0; len];
            c.host.random(&mut buf);
        }
    }
    Ok(buf)
}

use crate::host::Input;

/// Write all of `data`, as far as the file accepts it.
pub(super) fn write_data(c: &mut Ctx, f: &Rc<OpenFile>, data: &[u8], at: Option<u64>) -> Ret {
    if !f.can_write() {
        return Err(Errno::Badf.into());
    }
    let len = data.len() as u64;
    match &f.kind {
        Kind::File(ino) => {
            let append = f.flags.get() & O_APPEND != 0;
            let from = if append { c.s.vfs.size(*ino)? } else { at.unwrap_or(f.pos.get()) };
            if data.is_empty() {
                return Ok(0);
            }
            c.load(c.s.vfs.missing_for_change(*ino, from, len, None))?;
            c.s.write_back(*ino);
            c.stamp();
            let n = c.s.vfs.write_at(*ino, from, data)? as u64;
            c.s.reread(*ino);
            if at.is_none() {
                f.pos.set(from + n);
            }
            Ok(n)
        }
        Kind::Null | Kind::Zero | Kind::Random => Ok(len),
        Kind::Full => Err(Errno::Nospc.into()),
        _ if at.is_some() => Err(Errno::Spipe.into()),
        Kind::HostOutput(s) => {
            c.host.output(*s, data);
            Ok(len)
        }
        Kind::PipeWrite(p) | Kind::Socket(Socket { tx: p, .. }) => {
            let ended = matches!(&f.kind, Kind::Socket(s) if s.no_write.get());
            if p.readers.get() == 0 || ended {
                let info = Info::from_process(0, c.t.pid, UID);
                c.t.pending.add(signal::SIGPIPE, info);
                return Err(Errno::Pipe.into());
            }
            let rest = &data[(c.t.progress as usize).min(data.len())..];
            let mut buf = p.data.borrow_mut();
            let room = PIPE_CAPACITY - buf.len();
            let n = if rest.len() <= PIPE_BUF && room < rest.len() { 0 } else { room.min(rest.len()) };
            buf.extend(&rest[..n]);
            drop(buf);
            if n > 0 {
                p.changes.set(p.changes.get() + 1);
                c.s.wake(Chan::Pipe(p.id));
            }
            if n == rest.len() {
                return Ok(len);
            }
            if f.nonblocking() && n > 0 {
                return Ok(n as u64);
            }
            c.t.progress += n as u64;
            Err(not_ready(f))
        }
        Kind::Event(e) => {
            let add = data.get(..8).map(|b| u64::from_le_bytes(b.try_into().unwrap()));
            let add = add.filter(|v| *v != u64::MAX).ok_or(Errno::Inval)?;
            let Some(v) = e.value.get().checked_add(add).filter(|v| *v < u64::MAX) else {
                return Err(not_ready(f));
            };
            e.value.set(v);
            e.changes.set(e.changes.get() + 1);
            c.s.wake(Chan::Event(e.id));
            Ok(8)
        }
        Kind::Terminal(t) => {
            if t.master.is_some() && t.masters.get() == 0 {
                return Err(Errno::Io.into());
            }
            if t.tty.borrow().termios.stops_output() {
                foreground_only(c, t, signal::SIGTTOU)?;
            }
            if t.master.as_ref().is_some_and(|m| m.borrow().len() >= PIPE_CAPACITY) {
                return Err(not_ready(f));
            }
            let out = t.tty.borrow().output(data);
            c.s.show(t, &out, c.host);
            Ok(len)
        }
        Kind::Master(t) => {
            c.s.type_into(t, data, c.host);
            Ok(len)
        }
        Kind::HostInput | Kind::PipeRead(_) | Kind::Text(_) | Kind::Watcher(_) => Err(Errno::Badf.into()),
        Kind::Dir(..) | Kind::Epoll(_) | Kind::Timer(_) => Err(Errno::Inval.into()),
    }
}

pub(super) fn read(c: &mut Ctx, a: &Args) -> Ret {
    read_to(c, a, None)
}
pub(super) fn pread64(c: &mut Ctx, a: &Args) -> Ret {
    if (a[3] as i64) < 0 {
        return Err(Errno::Inval.into());
    }
    read_to(c, a, Some(a[3]))
}
fn read_to(c: &mut Ctx, a: &Args, at: Option<u64>) -> Ret {
    let f = c.file(a[0])?;
    let len = a[2].min(IO_CHUNK) as usize;
    // A stream's data is gone once read, so check the buffer first. Reading less
    // than the buffer holds is normal, so only its start must be valid.
    if len > 0 && !matches!(f.kind, Kind::File(_)) && !c.mem().can_write(a[1], 1) {
        return Err(Errno::Fault.into());
    }
    let data = read_data(c, &f, len, at)?;
    c.mem().write_bytes(a[1], &data)?;
    Ok(data.len() as u64)
}

pub(super) fn write(c: &mut Ctx, a: &Args) -> Ret {
    let f = c.file(a[0])?;
    let data = c.mem().read_bytes(a[1], a[2].min(IO_CHUNK) as usize)?;
    write_data(c, &f, &data, None)
}
pub(super) fn pwrite64(c: &mut Ctx, a: &Args) -> Ret {
    let f = c.file(a[0])?;
    if (a[3] as i64) < 0 {
        return Err(Errno::Inval.into());
    }
    let data = c.mem().read_bytes(a[1], a[2].min(IO_CHUNK) as usize)?;
    write_data(c, &f, &data, Some(a[3]))
}

/// The buffers of a vector call, cut to what one call handles.
pub(super) fn vector(c: &mut Ctx, at: u64, count: u64) -> SysResult<Vec<(u64, usize)>> {
    if count > 1024 {
        return Err(Errno::Inval);
    }
    let (mut list, mut total, mut room) = (Vec::new(), 0u64, IO_CHUNK);
    for i in 0..count {
        let at = at.wrapping_add(i * 16);
        let (base, len) = (c.mem().read_u64(at)?, c.mem().read_u64(at.wrapping_add(8))?);
        total = total.checked_add(len).filter(|t| *t <= IO_MAX).ok_or(Errno::Inval)?;
        let n = len.min(room);
        room -= n;
        list.push((base, n as usize));
    }
    Ok(list)
}

pub(super) fn writev(c: &mut Ctx, a: &Args) -> Ret {
    writev_at(c, a, None)
}
pub(super) fn pwritev(c: &mut Ctx, a: &Args) -> Ret {
    let at = u64::try_from(a[3] as i64).map_err(|_| Errno::Inval)?;
    writev_at(c, a, Some(at))
}
fn writev_at(c: &mut Ctx, a: &Args, at: Option<u64>) -> Ret {
    let f = c.file(a[0])?;
    let mut data = Vec::new();
    for (base, len) in vector(c, a[1], a[2])? {
        data.extend(c.mem().read_bytes(base, len)?);
    }
    write_data(c, &f, &data, at)
}

pub(super) fn readv(c: &mut Ctx, a: &Args) -> Ret {
    readv_at(c, a, None)
}
pub(super) fn preadv(c: &mut Ctx, a: &Args) -> Ret {
    let at = u64::try_from(a[3] as i64).map_err(|_| Errno::Inval)?;
    readv_at(c, a, Some(at))
}
fn readv_at(c: &mut Ctx, a: &Args, at: Option<u64>) -> Ret {
    let f = c.file(a[0])?;
    let list = vector(c, a[1], a[2])?;
    let data = read_data(c, &f, list.iter().map(|b| b.1).sum(), at)?;
    let mut rest = &data[..];
    for (base, len) in list {
        let (part, tail) = rest.split_at(len.min(rest.len()));
        c.mem().write_bytes(base, part)?;
        rest = tail;
    }
    Ok(data.len() as u64)
}

pub(super) fn lseek(c: &mut Ctx, a: &Args) -> Ret {
    let f = c.file(a[0])?;
    let size = match &f.kind {
        Kind::File(ino) => c.s.vfs.size(*ino)?,
        Kind::Text(text) => text.len() as u64,
        Kind::Dir(_, list) => {
            if a[1] == 0 && a[2] == 0 {
                list.take();
            }
            0
        }
        Kind::Null | Kind::Zero | Kind::Full | Kind::Random => return Ok(0),
        _ => return Err(Errno::Spipe.into()),
    };
    let base = match a[2] as u32 {
        0 => 0,
        1 => f.pos.get(),
        2 => size,
        _ => return Err(Errno::Inval.into()),
    };
    let to = (base as i64).checked_add(a[1] as i64).filter(|v| *v >= 0).ok_or(Errno::Inval)? as u64;
    f.pos.set(to);
    Ok(to)
}

pub(super) fn ftruncate(c: &mut Ctx, a: &Args) -> Ret {
    let f = c.file(a[0])?;
    match f.kind {
        Kind::File(ino) if f.can_write() && a[1] as i64 >= 0 => {
            set_size(c, ino, a[1])?;
            Ok(0)
        }
        _ => Err(Errno::Inval.into()),
    }
}

pub(super) fn set_size(c: &mut Ctx, ino: usize, size: u64) -> Result<(), Stop> {
    c.load(c.s.vfs.missing_for_change(ino, size, 0, Some(size)))?;
    c.s.write_back(ino);
    c.stamp();
    c.s.vfs.truncate(ino, size)?;
    c.s.reread(ino);
    Ok(())
}

pub(super) fn truncate(c: &mut Ctx, a: &Args) -> Ret {
    let path = c.path(AT_FDCWD as u64, a[0])?;
    let m = c.s.vfs.stat(&path)?;
    match m.file_type {
        FileType::Dir => return Err(Errno::Isdir.into()),
        _ if a[1] as i64 >= 0 => {}
        _ => return Err(Errno::Inval.into()),
    }
    if m.mode & 0o222 == 0 {
        return Err(Errno::Acces.into());
    }
    set_size(c, m.ino, a[1])?;
    Ok(0)
}

/// Writes reach the file system at once. If the host saves files, wait for that.
pub(super) fn fsync(c: &mut Ctx, a: &Args) -> Ret {
    match c.file(a[0])?.kind {
        Kind::File(ino) => c.s.write_back(ino),
        Kind::Dir(..) => {}
        _ => return Err(Errno::Inval.into()),
    }
    wait_saved(c)
}

/// Wait until the host saved the file system as it is now.
pub(super) fn wait_saved(c: &mut Ctx) -> Ret {
    let now = c.s.vfs.generation();
    let point = *c.t.save_point.get_or_insert(now);
    if !c.s.config.saves || c.s.saved_point >= point {
        return Ok(0);
    }
    c.s.save_wanted = true;
    Err(Stop::Wait(vec![Chan::Storage]))
}
pub(super) fn fdatasync(c: &mut Ctx, a: &Args) -> Ret {
    fsync(c, a)
}

// ---- file information ----

struct Stat {
    ino: u64,
    mode: u32,
    nlink: u32,
    rdev: u64,
    size: u64,
    /// Milliseconds.
    times: [u64; 3],
}

const S_IFIFO: u32 = 0o010_000;
const S_IFCHR: u32 = 0o020_000;
const S_IFREG: u32 = 0o100_000;
const S_IFSOCK: u32 = 0o140_000;

impl Stat {
    fn of(m: Metadata) -> Stat {
        let kind = match m.file_type {
            FileType::Dir => 0o040_000,
            FileType::File => 0o100_000,
            FileType::Symlink => 0o120_000,
        };
        // Inode 0 looks like "none" to some programs.
        Stat { ino: m.ino as u64 + 1, mode: kind | m.mode, nlink: m.nlink, rdev: 0, size: m.size, times: [m.mtime, m.ctime, m.btime] }
    }
    fn special(mode: u32, rdev: u64, ino: u64) -> Stat {
        Stat { ino: ino + (1 << 32), mode, nlink: 1, rdev, size: 0, times: [0; 3] }
    }
    fn terminal(t: &Terminal) -> Stat {
        Stat::special(S_IFCHR | 0o620, 136 << 8 | t.id as u64, 1000 + t.id as u64)
    }

    fn to_bytes(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(128);
        let mut put = |v: u64, n: usize| b.extend_from_slice(&v.to_le_bytes()[..n]);
        put(1, 8); // st_dev
        put(self.ino, 8);
        put(self.mode as u64, 4);
        put(self.nlink as u64, 4);
        put(UID as u64, 4);
        put(UID as u64, 4);
        put(self.rdev, 8);
        put(0, 8);
        put(self.size, 8);
        put(PAGE, 4);
        put(0, 4);
        put(self.size.div_ceil(512), 8);
        // Access time is not tracked: report the modification time.
        for ms in [self.times[0], self.times[0], self.times[1]] {
            put(ms / 1000, 8);
            put(ms % 1000 * 1_000_000, 8);
        }
        put(0, 8);
        b
    }

    fn to_statx(&self) -> Vec<u8> {
        const BASIC_AND_BTIME: u64 = 0xfff;
        let mut b = Vec::with_capacity(256);
        let mut put = |v: u64, n: usize| b.extend_from_slice(&v.to_le_bytes()[..n]);
        put(BASIC_AND_BTIME, 4);
        put(PAGE, 4);
        put(0, 8);
        put(self.nlink as u64, 4);
        put(UID as u64, 4);
        put(UID as u64, 4);
        put(self.mode as u64, 4);
        put(self.ino, 8);
        put(self.size, 8);
        put(self.size.div_ceil(512), 8);
        put(0, 8);
        for ms in [self.times[0], self.times[2], self.times[1], self.times[0]] {
            put(ms / 1000, 8);
            put(ms % 1000 * 1_000_000, 8);
        }
        put(self.rdev >> 8, 4);
        put(self.rdev & 0xff, 4);
        put(0, 4); // device 0:1, as in st_dev
        put(1, 4);
        b.resize(256, 0);
        b
    }
}

fn stat_file(c: &mut Ctx, f: &OpenFile) -> SysResult<Stat> {
    Ok(match &f.kind {
        Kind::File(ino) | Kind::Dir(ino, _) => Stat::of(c.s.vfs.metadata_of(*ino)?),
        Kind::Terminal(t) | Kind::Master(t) => Stat::terminal(t),
        Kind::HostInput => Stat::special(S_IFIFO | 0o600, 0, 1),
        Kind::HostOutput(crate::host::Stream::Out) => Stat::special(S_IFIFO | 0o600, 0, 2),
        Kind::HostOutput(_) => Stat::special(S_IFIFO | 0o600, 0, 3),
        Kind::PipeRead(p) | Kind::PipeWrite(p) => Stat::special(S_IFIFO | 0o600, 0, 1 << 33 | p.id as u64),
        Kind::Socket(s) => Stat::special(S_IFSOCK | 0o777, 0, 1 << 33 | s.rx.id as u64),
        Kind::Text(_) => Stat::special(S_IFREG | 0o444, 0, 5),
        Kind::Event(_) | Kind::Epoll(_) | Kind::Timer(_) | Kind::Watcher(_) => Stat::special(0o600, 0, 4),
        Kind::Null | Kind::Zero | Kind::Full | Kind::Random => return stat_path(c, &f.path, true),
    })
}

fn stat_path(c: &mut Ctx, path: &str, follow: bool) -> SysResult<Stat> {
    let real = if follow { c.real(path) } else { path.to_string() };
    let path = real.as_str();
    if let Some(f) = c.own_fd(path) {
        return stat_file(c, &*f?);
    }
    if proc::text(c, path).is_some() {
        return Ok(Stat::special(S_IFREG | 0o444, 0, 5));
    }
    if let Some(name) = path.strip_prefix("/dev/") {
        if let Some((_, rdev)) = DEVICES.iter().find(|d| d.0 == name) {
            return Ok(Stat::special(S_IFCHR | 0o666, *rdev, *rdev));
        }
        if let Some(t) = name.strip_prefix("pts/").and_then(|n| n.parse().ok()).and_then(|n: u32| c.s.terminals.get(&n)) {
            return Ok(Stat::terminal(t));
        }
    }
    Ok(Stat::of(if follow { c.s.vfs.stat(path)? } else { c.s.vfs.lstat(path)? }))
}

fn stat_at(c: &mut Ctx, dirfd: u64, at: u64, flags: u64) -> SysResult<Stat> {
    if flags & AT_EMPTY_PATH != 0 && c.text(at)?.is_empty() {
        if dirfd as i32 == AT_FDCWD {
            let cwd = c.p().cwd.clone();
            return stat_path(c, &cwd, true);
        }
        let f = c.file(dirfd)?;
        return stat_file(c, &f);
    }
    let path = c.path(dirfd, at)?;
    stat_path(c, &path, flags & AT_NOFOLLOW == 0)
}

pub(super) fn fstat(c: &mut Ctx, a: &Args) -> Ret {
    let f = c.file(a[0])?;
    let s = stat_file(c, &f)?;
    c.mem().write_bytes(a[1], &s.to_bytes())?;
    Ok(0)
}

pub(super) fn newfstatat(c: &mut Ctx, a: &Args) -> Ret {
    let flags = a[3] as u32 as u64;
    if flags & !(AT_NOFOLLOW | AT_NO_AUTOMOUNT | AT_EMPTY_PATH) != 0 {
        return Err(Errno::Inval.into());
    }
    let s = stat_at(c, a[0], a[1], flags)?;
    c.mem().write_bytes(a[2], &s.to_bytes())?;
    Ok(0)
}

pub(super) fn statx(c: &mut Ctx, a: &Args) -> Ret {
    const SYNC_TYPE: u64 = 0x6000;
    let flags = a[2] as u32 as u64;
    if flags & !(AT_NOFOLLOW | AT_NO_AUTOMOUNT | AT_EMPTY_PATH | SYNC_TYPE) != 0 {
        return Err(Errno::Inval.into());
    }
    let s = stat_at(c, a[0], a[1], flags)?;
    c.mem().write_bytes(a[4], &s.to_statx())?;
    Ok(0)
}

pub(super) fn faccessat(c: &mut Ctx, a: &Args) -> Ret {
    access(c, a, 0)
}
pub(super) fn faccessat2(c: &mut Ctx, a: &Args) -> Ret {
    access(c, a, a[3] as u32 as u64)
}
fn access(c: &mut Ctx, a: &Args, flags: u64) -> Ret {
    const EACCESS: u64 = 0x200;
    if a[2] & !7 != 0 || flags & !(EACCESS | AT_NOFOLLOW | AT_EMPTY_PATH) != 0 {
        return Err(Errno::Inval.into());
    }
    let mode = stat_at(c, a[0], a[1], flags)?.mode;
    let denied = (a[2] & 1 != 0 && mode & 0o111 == 0) || (a[2] & 2 != 0 && mode & 0o222 == 0);
    if denied { Err(Errno::Acces.into()) } else { Ok(0) }
}

pub(super) fn readlinkat(c: &mut Ctx, a: &Args) -> Ret {
    let path = c.path(a[0], a[1])?;
    let target = if path == "/proc/self/exe" {
        c.p().exe.clone()
    } else if path == "/proc/self/cwd" {
        c.p().cwd.clone()
    } else if path.starts_with("/proc/self/fd/") {
        c.own_fd(&path).ok_or(Errno::Noent)??.path.clone()
    } else {
        c.s.vfs.readlink(&path)?
    };
    let n = target.len().min(a[3] as usize);
    if n == 0 {
        return Err(Errno::Inval.into());
    }
    c.mem().write_bytes(a[2], &target.as_bytes()[..n])?;
    Ok(n as u64)
}

pub(super) fn getdents64(c: &mut Ctx, a: &Args) -> Ret {
    let f = c.file(a[0])?;
    let Kind::Dir(ino, list) = &f.kind else { return Err(Errno::Notdir.into()) };
    if list.borrow().is_none() {
        let mut all: Vec<Entry> = [".", ".."].iter().map(|n| Entry { name: n.to_string(), ino: *ino as u64 + 1, kind: 4 }).collect();
        for e in c.s.vfs.readdir_ino(*ino)? {
            let device = f.path == "/dev" && DEVICES.iter().any(|d| d.0 == e.name);
            let kind = match c.s.vfs.metadata_of(e.ino)?.file_type {
                _ if device => 2,
                FileType::Dir => 4,
                FileType::File => 8,
                FileType::Symlink => 10,
            };
            all.push(Entry { name: e.name, ino: e.ino as u64 + 1, kind });
        }
        if f.path == "/dev/pts" {
            all.extend(c.s.terminals.keys().map(|id| Entry { name: id.to_string(), ino: 1 << 32 | *id as u64, kind: 2 }));
        }
        *list.borrow_mut() = Some(all);
    }
    let list = list.borrow();
    let entries = list.as_deref().unwrap_or(&[]);
    let (mut out, mut at) = (Vec::new(), f.pos.get() as usize);
    while let Some(e) = entries.get(at) {
        let len = (19 + e.name.len() + 1).next_multiple_of(8);
        if out.len() + len > a[2] as usize {
            if out.is_empty() {
                return Err(Errno::Inval.into());
            }
            break;
        }
        let start = out.len();
        at += 1;
        out.extend_from_slice(&e.ino.to_le_bytes());
        out.extend_from_slice(&(at as u64).to_le_bytes());
        out.extend_from_slice(&(len as u16).to_le_bytes());
        out.push(e.kind);
        out.extend_from_slice(e.name.as_bytes());
        out.resize(start + len, 0);
    }
    c.mem().write_bytes(a[1], &out)?;
    f.pos.set(at as u64);
    Ok(out.len() as u64)
}

// ---- changing the tree ----

pub(super) fn mkdirat(c: &mut Ctx, a: &Args) -> Ret {
    let path = c.path(a[0], a[1])?;
    if path == "/" {
        return Err(Errno::Exist.into());
    }
    c.stamp();
    let mode = a[2] as u32 & !c.p().umask;
    let ino = c.s.vfs.mkdir(&path)?;
    c.s.vfs.set_mode(ino, mode)?;
    Ok(0)
}

pub(super) fn unlinkat(c: &mut Ctx, a: &Args) -> Ret {
    let flags = a[2] as u32 as u64;
    if flags & !AT_REMOVEDIR != 0 {
        return Err(Errno::Inval.into());
    }
    let path = c.path(a[0], a[1])?;
    if path == "/" {
        return Err(Errno::Busy.into());
    }
    c.stamp();
    if flags != 0 { c.s.vfs.rmdir(&path)? } else { c.s.vfs.unlink(&path)? }
    Ok(0)
}

pub(super) fn symlinkat(c: &mut Ctx, a: &Args) -> Ret {
    let target = c.text(a[0])?;
    let path = c.path(a[1], a[2])?;
    if target.is_empty() {
        return Err(Errno::Noent.into());
    }
    c.stamp();
    c.s.vfs.symlink(&target, &path)?;
    Ok(0)
}

pub(super) fn linkat(c: &mut Ctx, a: &Args) -> Ret {
    let (from, to) = (c.path(a[0], a[1])?, c.path(a[2], a[3])?);
    if a[4] & !AT_FOLLOW != 0 {
        return Err(Errno::Inval.into());
    }
    let m = if a[4] & AT_FOLLOW != 0 { c.s.vfs.stat(&from)? } else { c.s.vfs.lstat(&from)? };
    match m.file_type {
        FileType::Dir => return Err(Errno::Perm.into()),
        // The file system links files only; a link to a link is not stored.
        FileType::Symlink => return Err(Errno::Notsup.into()),
        FileType::File => {}
    }
    c.stamp();
    c.s.vfs.link(&from, &to)?;
    Ok(0)
}

pub(super) fn renameat(c: &mut Ctx, a: &Args) -> Ret {
    renameat2(c, &[a[0], a[1], a[2], a[3], 0, 0])
}
pub(super) fn renameat2(c: &mut Ctx, a: &Args) -> Ret {
    const NOREPLACE: u64 = 1;
    let (from, to) = (c.path(a[0], a[1])?, c.path(a[2], a[3])?);
    if a[4] & !NOREPLACE != 0 || to.strip_prefix(&from).is_some_and(|r| r.starts_with('/')) {
        return Err(Errno::Inval.into());
    }
    if from == "/" || to == "/" {
        return Err(Errno::Busy.into());
    }
    if a[4] & NOREPLACE != 0 && c.s.vfs.lstat(&to).is_ok() {
        return Err(Errno::Exist.into());
    }
    c.stamp();
    c.s.vfs.rename(&from, &to)?;
    Ok(0)
}

pub(super) fn fchmodat(c: &mut Ctx, a: &Args) -> Ret {
    let path = c.path(a[0], a[1])?;
    let ino = c.s.vfs.resolve(&path)?;
    c.stamp();
    c.s.vfs.set_mode(ino, a[2] as u32)?;
    Ok(0)
}
pub(super) fn fchmod(c: &mut Ctx, a: &Args) -> Ret {
    match c.file(a[0])?.kind {
        Kind::File(ino) | Kind::Dir(ino, _) => {
            c.stamp();
            c.s.vfs.set_mode(ino, a[1] as u32)?;
            Ok(0)
        }
        _ => Err(Errno::Inval.into()),
    }
}

/// There is one user, so a file can only be given to that user.
fn chown(uid: u64, gid: u64) -> Ret {
    let ours = |id: u64| id as u32 == u32::MAX || id as u32 == UID;
    if ours(uid) && ours(gid) { Ok(0) } else { Err(Errno::Perm.into()) }
}
pub(super) fn fchownat(c: &mut Ctx, a: &Args) -> Ret {
    stat_at(c, a[0], a[1], a[4] & (AT_NOFOLLOW | AT_EMPTY_PATH))?;
    chown(a[2], a[3])
}
pub(super) fn fchown(c: &mut Ctx, a: &Args) -> Ret {
    c.file(a[0])?;
    chown(a[1], a[2])
}

pub(super) fn utimensat(c: &mut Ctx, a: &Args) -> Ret {
    const NOW: u64 = 0x3fff_ffff;
    const OMIT: u64 = 0x3fff_fffe;
    let ino = if a[1] == 0 {
        match c.file(a[0])?.kind {
            Kind::File(ino) | Kind::Dir(ino, _) => ino,
            _ => return Err(Errno::Inval.into()),
        }
    } else {
        let path = c.path(a[0], a[1])?;
        if a[3] & AT_NOFOLLOW != 0 { c.s.vfs.lstat(&path)?.ino } else { c.s.vfs.resolve(&path)? }
    };
    c.stamp();
    let now = c.host.realtime() / 1_000_000;
    let mtime = if a[2] == 0 {
        now
    } else {
        // Only the modification time is stored.
        let (s, ns) = (c.mem().read_u64(a[2] + 16)?, c.mem().read_u64(a[2] + 24)?);
        match ns {
            OMIT => return Ok(0),
            NOW => now,
            ns if ns < 1_000_000_000 && s as i64 >= 0 => s.saturating_mul(1000).saturating_add(ns / 1_000_000),
            _ => return Err(Errno::Inval.into()),
        }
    };
    c.s.vfs.set_mtime(ino, mtime)?;
    Ok(0)
}

// ---- working directory ----

pub(super) fn getcwd(c: &mut Ctx, a: &Args) -> Ret {
    let mut b = c.p().cwd.clone().into_bytes();
    b.push(0);
    if b.len() as u64 > a[1] {
        return Err(Errno::Range.into());
    }
    c.mem().write_bytes(a[0], &b)?;
    Ok(b.len() as u64)
}
pub(super) fn chdir(c: &mut Ctx, a: &Args) -> Ret {
    let path = c.path(AT_FDCWD as u64, a[0])?;
    if c.s.vfs.stat(&path)?.file_type != FileType::Dir {
        return Err(Errno::Notdir.into());
    }
    c.p().cwd = c.s.vfs.realpath(&path)?;
    Ok(0)
}
pub(super) fn fchdir(c: &mut Ctx, a: &Args) -> Ret {
    let f = c.file(a[0])?;
    if !matches!(f.kind, Kind::Dir(..)) {
        return Err(Errno::Notdir.into());
    }
    c.p().cwd = f.path.clone();
    Ok(0)
}
pub(super) fn umask(c: &mut Ctx, a: &Args) -> Ret {
    Ok(std::mem::replace(&mut c.p().umask, a[0] as u32 & 0o777) as u64)
}

// ---- terminals ----

pub(super) fn ioctl(c: &mut Ctx, a: &Args) -> Ret {
    let f = c.file(a[0])?;
    let (cmd, arg) = (a[1] as u32, a[2]);
    match cmd {
        0x5451 | 0x5450 => {
            c.p().files.set_cloexec(a[0], cmd == 0x5451)?;
            return Ok(0);
        }
        0x5421 => {
            let on = c.mem().read_u32(arg)? != 0;
            f.flags.set(f.flags.get() & !O_NONBLOCK | if on { O_NONBLOCK } else { 0 });
            return Ok(0);
        }
        0x541b => {
            let n = match &f.kind {
                Kind::PipeRead(p) | Kind::Socket(Socket { rx: p, .. }) => p.data.borrow().len(),
                Kind::Watcher(w) => w.queue.borrow().iter().map(Vec::len).sum(),
                Kind::Text(text) => text.len().saturating_sub(f.pos.get() as usize),
                Kind::Terminal(t) => t.tty.borrow().available(),
                Kind::Master(t) => t.master.as_ref().map_or(0, |m| m.borrow().len()),
                Kind::File(ino) => c.s.vfs.size(*ino)?.saturating_sub(f.pos.get()) as usize,
                _ => return Err(Errno::Notty.into()),
            };
            c.mem().write_u32(arg, n as u32)?;
            return Ok(0);
        }
        _ => {}
    }
    let (t, master) = match &f.kind {
        Kind::Terminal(t) => (t.clone(), false),
        Kind::Master(t) => (t.clone(), true),
        _ => return Err(Errno::Notty.into()),
    };
    let pid = c.t.pid;
    let p = c.p();
    let (sid, pgid) = (p.sid, p.pgid);
    let own = p.terminal.as_ref().is_some_and(|o| o.id == t.id) && t.session.get() == sid;
    match cmd {
        0x5401 => {
            let b = t.tty.borrow().termios.to_bytes();
            c.mem().write_bytes(arg, &b)?;
        }
        0x5402..=0x5404 => {
            let b = c.mem().read_bytes(arg, Termios::SIZE)?;
            foreground_only(c, &t, signal::SIGTTOU)?;
            let mut tty = t.tty.borrow_mut();
            if cmd == 0x5404 {
                tty.flush();
            }
            tty.set_termios(Termios::from_bytes(&b.try_into().unwrap()));
        }
        // Output is never held back, so there is nothing to wait for.
        0x5409 if arg != 0 => {}
        0x540b if arg < 3 => {
            if arg != 1 {
                t.tty.borrow_mut().flush();
            }
        }
        0x540e => {
            if own {
                return Ok(0);
            }
            if sid != pid || p.terminal.is_some() || t.session.get() != 0 {
                return Err(Errno::Perm.into());
            }
            p.terminal = Some(t.clone());
            t.session.set(sid);
            t.foreground.set(pgid);
        }
        0x540f | 0x5429 => {
            if !own && !master {
                return Err(Errno::Notty.into());
            }
            let v = if cmd == 0x540f { t.foreground.get() } else { t.session.get() };
            c.mem().write_u32(arg, v)?;
        }
        0x5410 => {
            if !own {
                return Err(Errno::Notty.into());
            }
            let group = c.mem().read_u32(arg)?;
            foreground_only(c, &t, signal::SIGTTOU)?;
            if !c.s.procs.values().any(|p| p.pgid == group && p.sid == sid && p.status.is_none()) {
                return Err(Errno::Perm.into());
            }
            t.foreground.set(group);
        }
        0x5413 => {
            let w = t.tty.borrow().winsize;
            let b = [w.rows, w.cols, 0, 0].map(u16::to_le_bytes).concat();
            c.mem().write_bytes(arg, &b)?;
        }
        0x5414 => {
            let v = c.mem().read_u64(arg)?;
            c.s.resize_terminal(&t, Winsize { rows: v as u16, cols: (v >> 16) as u16 });
        }
        0x5422 => {
            if !own {
                return Err(Errno::Notty.into());
            }
            p.terminal = None;
            if sid == pid {
                t.session.set(0);
                t.foreground.set(0);
            }
        }
        0x8004_5430 if master => c.mem().write_u32(arg, t.id)?,
        0x4004_5431 if master => {} // slaves are never locked
        _ => return Err(Errno::Notty.into()),
    }
    Ok(0)
}

pub(super) fn eventfd2(c: &mut Ctx, a: &Args) -> Ret {
    const SEMAPHORE: u32 = 1;
    let flags = a[1] as u32;
    if flags & !(SEMAPHORE | O_CLOEXEC | O_NONBLOCK) != 0 {
        return Err(Errno::Inval.into());
    }
    let id = c.s.new_object();
    let counter = Counter { id, value: Cell::new(a[0] as u32 as u64), semaphore: flags & SEMAPHORE != 0, changes: Cell::new(0) };
    let f = OpenFile::new(Kind::Event(counter), "anon_inode:[eventfd]", O_RDWR | flags & O_NONBLOCK);
    Ok(c.install(f, flags & O_CLOEXEC != 0)?)
}

pub(super) fn epoll_create1(c: &mut Ctx, a: &Args) -> Ret {
    let flags = a[0] as u32;
    if flags & !O_CLOEXEC != 0 {
        return Err(Errno::Inval.into());
    }
    let f = OpenFile::new(Kind::Epoll(RefCell::default()), "anon_inode:[eventpoll]", O_RDWR);
    Ok(c.install(f, flags != 0)?)
}
