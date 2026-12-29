//! Socket pairs. Named and network sockets come with M5.

use super::files::{install_two, read_data, vector, write_data};
use super::*;
use crate::file::*;
use crate::mm::PAGE;
use std::cell::Cell;

const AF_UNIX: u32 = 1;
const SOCK_STREAM: u32 = 1;
const MSG_PEEK: u32 = 2;
const MSG_DONTWAIT: u32 = 0x40;
const MSG_NOSIGNAL: u32 = 0x4000;
const MSG_CMSG_CLOEXEC: u32 = 0x4000_0000;

pub(super) fn socketpair(c: &mut Ctx, a: &Args) -> Ret {
    let (kind, flags) = (a[1] as u32 & 0xf, a[1] as u32 & !0xf);
    if a[0] as u32 != AF_UNIX || kind != SOCK_STREAM || a[2] as u32 > 1 {
        return Err(Errno::Notsup.into());
    }
    if flags & !(O_CLOEXEC | O_NONBLOCK) != 0 {
        return Err(Errno::Inval.into());
    }
    let (x, y) = (c.s.new_pipe(), c.s.new_pipe());
    let end = |rx: &Rc<Pipe>, tx: &Rc<Pipe>| {
        let s = Socket { rx: rx.clone(), tx: tx.clone(), no_read: Cell::new(false), no_write: Cell::new(false) };
        OpenFile::new(Kind::Socket(s), "socket:", O_RDWR | flags & O_NONBLOCK)
    };
    install_two(c, end(&x, &y), end(&y, &x), flags & O_CLOEXEC != 0, a[3])
}

/// The open file behind a descriptor, which must be a socket.
fn socket(c: &mut Ctx, fd: u64) -> SysResult<Rc<OpenFile>> {
    let f = c.file(fd)?;
    if matches!(f.kind, Kind::Socket(_)) { Ok(f) } else { Err(Errno::Notsock) }
}

pub(super) fn shutdown(c: &mut Ctx, a: &Args) -> Ret {
    let f = socket(c, a[0])?;
    let Kind::Socket(s) = &f.kind else { return Err(Errno::Notsock.into()) };
    let how = a[1] as u32;
    if how > 2 {
        return Err(Errno::Inval.into());
    }
    if how != 1 {
        s.stop_reading();
    }
    if how != 0 {
        s.stop_writing();
    }
    c.s.wake(Chan::Pipe(s.rx.id));
    c.s.wake(Chan::Pipe(s.tx.id));
    Ok(0)
}

fn send(c: &mut Ctx, f: &Rc<OpenFile>, data: &[u8], flags: u32) -> Ret {
    if flags & !(MSG_DONTWAIT | MSG_NOSIGNAL) != 0 {
        return Err(Errno::Notsup.into());
    }
    let already = c.t.pending.set & crate::signal::bit(crate::signal::SIGPIPE) != 0;
    let r = write_data(c, f, data, None);
    match r {
        Err(Stop::Error(Errno::Pipe)) if flags & MSG_NOSIGNAL != 0 && !already => {
            c.t.pending.remove(crate::signal::bit(crate::signal::SIGPIPE));
            r
        }
        Err(Stop::Wait(_)) if flags & MSG_DONTWAIT != 0 => {
            let sent = std::mem::take(&mut c.t.progress);
            if sent > 0 { Ok(sent) } else { Err(Errno::Again.into()) }
        }
        r => r,
    }
}

fn receive(c: &mut Ctx, f: &Rc<OpenFile>, len: usize, flags: u32) -> Result<Vec<u8>, Stop> {
    if flags & !(MSG_DONTWAIT | MSG_NOSIGNAL | MSG_PEEK | MSG_CMSG_CLOEXEC) != 0 {
        return Err(Errno::Notsup.into());
    }
    if let (Kind::Socket(s), true) = (&f.kind, flags & MSG_PEEK != 0) {
        let data = s.rx.data.borrow();
        if !data.is_empty() {
            return Ok(data.iter().take(len).copied().collect());
        }
    }
    match read_data(c, f, len, None) {
        Err(Stop::Wait(_)) if flags & MSG_DONTWAIT != 0 => Err(Errno::Again.into()),
        r => r,
    }
}

pub(super) fn sendto(c: &mut Ctx, a: &Args) -> Ret {
    let f = socket(c, a[0])?;
    let data = c.mem().read_bytes(a[1], a[2].min(IO_CHUNK) as usize)?;
    send(c, &f, &data, a[3] as u32)
}

pub(super) fn recvfrom(c: &mut Ctx, a: &Args) -> Ret {
    let f = socket(c, a[0])?;
    if a[2] > 0 && !c.mem().can_write(a[1], 1) {
        return Err(Errno::Fault.into());
    }
    let data = receive(c, &f, a[2].min(IO_CHUNK) as usize, a[3] as u32)?;
    c.mem().write_bytes(a[1], &data)?;
    if a[5] != 0 {
        c.mem().write_u32(a[5], 0)?; // no address: the peer has no name
    }
    Ok(data.len() as u64)
}

pub(super) fn sendmsg(c: &mut Ctx, a: &Args) -> Ret {
    let f = socket(c, a[0])?;
    let m = c.mem().read_bytes(a[1], 56)?;
    let word = |i: usize| u64::from_le_bytes(m[i * 8..i * 8 + 8].try_into().unwrap());
    if word(5) != 0 {
        return Err(Errno::Notsup.into()); // passing descriptors comes with M5
    }
    let mut data = Vec::new();
    for (base, len) in vector(c, word(2), word(3))? {
        data.extend(c.mem().read_bytes(base, len)?);
    }
    send(c, &f, &data, a[2] as u32)
}

pub(super) fn recvmsg(c: &mut Ctx, a: &Args) -> Ret {
    let f = socket(c, a[0])?;
    let m = c.mem().read_bytes(a[1], 56)?;
    let word = |i: usize| u64::from_le_bytes(m[i * 8..i * 8 + 8].try_into().unwrap());
    let list = vector(c, word(2), word(3))?;
    if list.iter().any(|(at, len)| *len > 0 && !c.mem().can_write(*at, 1)) || !c.mem().can_write(a[1], 56) {
        return Err(Errno::Fault.into());
    }
    let data = receive(c, &f, list.iter().map(|b| b.1).sum(), a[2] as u32)?;
    let mut rest = &data[..];
    for (base, len) in list {
        let (part, tail) = rest.split_at(len.min(rest.len()));
        c.mem().write_bytes(base, part)?;
        rest = tail;
    }
    c.mem().write_u32(a[1] + 8, 0)?; // no address
    c.mem().write_bytes(a[1] + 40, &[0; 12])?; // no control data, no flags
    Ok(data.len() as u64)
}

pub(super) fn getsockname(c: &mut Ctx, a: &Args) -> Ret {
    socket(c, a[0])?;
    // A socket pair has a family but no name.
    let room = c.mem().read_u32(a[2])? as usize;
    c.mem().write_bytes(a[1], &(AF_UNIX as u16).to_le_bytes()[..room.min(2)])?;
    c.mem().write_u32(a[2], 2)?;
    Ok(0)
}
pub(super) fn getpeername(c: &mut Ctx, a: &Args) -> Ret {
    getsockname(c, a)
}

pub(super) fn getsockopt(c: &mut Ctx, a: &Args) -> Ret {
    const SOL_SOCKET: u32 = 1;
    socket(c, a[0])?;
    let v = match (a[1] as u32, a[2] as u32) {
        (SOL_SOCKET, 3) => SOCK_STREAM,
        (SOL_SOCKET, 4 | 30 | 38) => 0, // no error, not listening, protocol 0
        (SOL_SOCKET, 7 | 8) => PIPE_CAPACITY as u32,
        (SOL_SOCKET, 39) => AF_UNIX,
        _ => return Err(Errno::Noprotoopt.into()),
    };
    let room = (c.mem().read_u32(a[4])? as usize).min(4);
    c.mem().write_bytes(a[3], &v.to_le_bytes()[..room])?;
    c.mem().write_u32(a[4], room as u32)?;
    Ok(0)
}

/// Copy between files inside the kernel. Returns the data that fits one call.
fn transfer(c: &mut Ctx, from: &Rc<OpenFile>, at: Option<u64>, to: &Rc<OpenFile>, to_at: Option<u64>, len: u64) -> Ret {
    let Kind::File(_) = from.kind else { return Err(Errno::Inval.into()) };
    let pos = at.unwrap_or(from.pos.get());
    let data = read_data(c, from, len.min(IO_CHUNK) as usize, Some(pos))?;
    if data.is_empty() {
        return Ok(0);
    }
    let n = write_data(c, to, &data, to_at)?;
    if at.is_none() {
        from.pos.set(pos + n);
    }
    Ok(n)
}
fn position(c: &mut Ctx, at: u64) -> SysResult<Option<u64>> {
    if at == 0 { Ok(None) } else { c.mem().read_u64(at).map(Some) }
}
fn advance(c: &mut Ctx, at: u64, old: Option<u64>, n: u64) -> SysResult<()> {
    old.map_or(Ok(()), |v| c.mem().write_bytes(at, &(v + n).to_le_bytes()))
}

pub(super) fn sendfile(c: &mut Ctx, a: &Args) -> Ret {
    let (to, from) = (c.file(a[0])?, c.file(a[1])?);
    let at = position(c, a[2])?;
    let n = transfer(c, &from, at, &to, None, a[3])?;
    advance(c, a[2], at, n)?;
    Ok(n)
}

pub(super) fn copy_file_range(c: &mut Ctx, a: &Args) -> Ret {
    let (from, to) = (c.file(a[0])?, c.file(a[2])?);
    if a[5] != 0 || !matches!(to.kind, Kind::File(_)) || to.flags.get() & O_APPEND != 0 {
        return Err(Errno::Inval.into());
    }
    let (at, to_at) = (position(c, a[1])?, position(c, a[3])?);
    let n = transfer(c, &from, at, &to, to_at, a[4])?;
    advance(c, a[1], at, n)?;
    advance(c, a[3], to_at, n)?;
    Ok(n)
}

pub(super) fn memfd_create(c: &mut Ctx, a: &Args) -> Ret {
    let flags = a[1] as u32;
    let name = c.text(a[0])?;
    if flags & !3 != 0 {
        return Err(Errno::Inval.into());
    }
    let p = c.p();
    p.files.next(0, p.max_files)?;
    // A file that is removed at once lives on until it is closed.
    let at = format!("/tmp/.memfd-{}", c.s.new_object());
    let options = crate::vfs::OpenOptions { create: true, exclusive: true, ..Default::default() };
    let ino = c.s.vfs.open(&at, options)?;
    c.s.vfs.set_mode(ino, 0o777)?;
    c.s.vfs.unlink(&at)?;
    c.install(OpenFile::new(Kind::File(ino), &format!("/memfd:{name}"), O_RDWR), flags & 1 != 0).map_err(Stop::from)
}

/// Give a file real length: `fallocate` without options.
pub(super) fn fallocate(c: &mut Ctx, a: &Args) -> Ret {
    let f = c.file(a[0])?;
    let Kind::File(ino) = f.kind else { return Err(Errno::Nodev.into()) };
    if !f.can_write() {
        return Err(Errno::Badf.into());
    }
    if a[1] != 0 {
        return Err(Errno::Notsup.into());
    }
    let end = a[2].checked_add(a[3]).filter(|e| *e < i64::MAX as u64 && a[3] > 0).ok_or(Errno::Inval)?;
    if end > c.s.vfs.size(ino)? {
        super::files::set_size(c, ino, end)?;
    }
    Ok(0)
}

pub(super) fn fadvise64(c: &mut Ctx, a: &Args) -> Ret {
    // Advice about access patterns: nothing to do.
    match c.file(a[0])?.kind {
        Kind::File(_) | Kind::Dir(..) if a[3] < 6 => Ok(0),
        Kind::PipeRead(_) | Kind::PipeWrite(_) | Kind::Socket(_) => Err(Errno::Spipe.into()),
        _ => Err(Errno::Inval.into()),
    }
}

fn statfs_at(c: &mut Ctx, at: u64) -> Ret {
    const TMPFS: u64 = 0x0102_1994;
    let r = crate::limits::RECOMMENDED;
    let (blocks, used) = (r.vfs_max_bytes / PAGE, c.s.vfs.physical_bytes().div_ceil(PAGE));
    let (files, free) = (r.vfs_max_inodes as u64, blocks.saturating_sub(used));
    let b = [TMPFS, PAGE, blocks, free, free, files, files, 0, 255, PAGE, 0, 0, 0, 0, 0].map(u64::to_le_bytes).concat();
    c.mem().write_bytes(at, &b)?;
    Ok(0)
}
pub(super) fn statfs(c: &mut Ctx, a: &Args) -> Ret {
    let path = c.path(-100i64 as u64, a[0])?;
    c.s.vfs.stat(&path)?;
    statfs_at(c, a[1])
}
pub(super) fn fstatfs(c: &mut Ctx, a: &Args) -> Ret {
    c.file(a[0])?;
    statfs_at(c, a[1])
}
