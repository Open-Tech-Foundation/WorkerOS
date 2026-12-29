//! Timers, file watching and file locks.

use super::*;
use crate::file::*;
use crate::locks::{Lock, Owner};
use crate::vfs::FileType;
use crate::watch::IN_IGNORED;

// ---- timers ----

pub(super) fn timerfd_create(c: &mut Ctx, a: &Args) -> Ret {
    let flags = a[1] as u32;
    if flags & !(O_CLOEXEC | O_NONBLOCK) != 0 || !matches!(a[0], 0 | 1 | 7) {
        return Err(Errno::Inval.into());
    }
    let t = Rc::new(Timer { id: c.s.new_object(), realtime: a[0] == 0, ..Default::default() });
    c.s.timers.push(Rc::downgrade(&t));
    let f = OpenFile::new(Kind::Timer(t), "anon_inode:[timerfd]", O_RDWR | flags & O_NONBLOCK);
    Ok(c.install(f, flags & O_CLOEXEC != 0)?)
}

fn timer(c: &mut Ctx, fd: u64) -> SysResult<Rc<Timer>> {
    match &c.file(fd)?.kind {
        Kind::Timer(t) => Ok(t.clone()),
        _ => Err(Errno::Inval),
    }
}

/// Interval and time left, as `itimerspec`.
fn remaining(c: &mut Ctx, t: &Timer) -> Vec<u8> {
    let left = t.next.get().map_or(0, |n| n.saturating_sub(c.host.monotonic()).max(1));
    [timespec(t.interval.get()), timespec(left)].concat()
}

pub(super) fn timerfd_settime(c: &mut Ctx, a: &Args) -> Ret {
    const ABSOLUTE: u64 = 1;
    let t = timer(c, a[0])?;
    if a[1] & !ABSOLUTE != 0 {
        return Err(Errno::Inval.into());
    }
    let (interval, first) = (read_timespec(c, a[2])?, read_timespec(c, a[2] + 16)?);
    let old = remaining(c, &t);
    let now = c.host.monotonic();
    let next = match first {
        0 => None,
        v if a[1] & ABSOLUTE == 0 => Some(now.saturating_add(v)),
        v if t.realtime => Some(now.saturating_add(v.saturating_sub(c.host.realtime()))),
        v => Some(v),
    };
    t.next.set(next);
    t.interval.set(interval);
    t.count.set(0);
    if a[3] != 0 {
        c.mem().write_bytes(a[3], &old)?;
    }
    Ok(0)
}

pub(super) fn timerfd_gettime(c: &mut Ctx, a: &Args) -> Ret {
    let t = timer(c, a[0])?;
    let b = remaining(c, &t);
    c.mem().write_bytes(a[1], &b)?;
    Ok(0)
}

/// Interval and time left of the process's alarm, as `itimerval`.
fn alarm(c: &mut Ctx) -> Vec<u8> {
    let now = c.host.monotonic();
    let (next, interval) = c.p().alarm.unwrap_or((now, 0));
    let us = |ns: u64| [ns / 1_000_000_000, ns % 1_000_000_000 / 1000].map(u64::to_le_bytes).concat();
    let left = next.saturating_sub(now);
    [us(interval), us(if left > 0 { left.max(1000) } else { 0 })].concat()
}

pub(super) fn getitimer(c: &mut Ctx, a: &Args) -> Ret {
    if a[0] != 0 {
        return Err(Errno::Inval.into()); // no timers on CPU time
    }
    let b = alarm(c);
    c.mem().write_bytes(a[1], &b)?;
    Ok(0)
}

pub(super) fn setitimer(c: &mut Ctx, a: &Args) -> Ret {
    if a[0] != 0 {
        return Err(Errno::Inval.into());
    }
    let mut time = |at: u64| -> SysResult<u64> {
        let (s, us) = (c.mem().read_u64(at)?, c.mem().read_u64(at + 8)?);
        if s as i64 >= 0 && us < 1_000_000 { Ok(s.saturating_mul(1_000_000_000).saturating_add(us * 1000)) } else { Err(Errno::Inval) }
    };
    let (interval, first) = if a[1] == 0 { (0, 0) } else { (time(a[1])?, time(a[1] + 16)?) };
    let old = alarm(c);
    let now = c.host.monotonic();
    c.p().alarm = (first != 0).then(|| (now.saturating_add(first), interval));
    if a[2] != 0 {
        c.mem().write_bytes(a[2], &old)?;
    }
    Ok(0)
}

// ---- watching files ----

pub(super) fn inotify_init1(c: &mut Ctx, a: &Args) -> Ret {
    let flags = a[0] as u32;
    if flags & !(O_CLOEXEC | O_NONBLOCK) != 0 {
        return Err(Errno::Inval.into());
    }
    let w = Rc::new(Watcher { id: c.s.new_object(), ..Default::default() });
    // Changes made before this do not concern the new watcher.
    c.s.report_changes();
    c.s.watchers.push(Rc::downgrade(&w));
    c.s.has_watchers();
    let f = OpenFile::new(Kind::Watcher(w), "anon_inode:inotify", flags & O_NONBLOCK);
    Ok(c.install(f, flags & O_CLOEXEC != 0)?)
}

pub(super) fn inotify_add_watch(c: &mut Ctx, a: &Args) -> Ret {
    const ONLYDIR: u32 = 0x100_0000;
    const DONT_FOLLOW: u32 = 0x200_0000;
    const MASK_CREATE: u32 = 0x1000_0000;
    const MASK_ADD: u32 = 0x2000_0000;
    let f = c.file(a[0])?;
    let Kind::Watcher(w) = &f.kind else { return Err(Errno::Inval.into()) };
    let mask = a[2] as u32;
    if mask & 0xfff == 0 {
        return Err(Errno::Inval.into());
    }
    let path = c.path(-100i64 as u64, a[1])?;
    let m = if mask & DONT_FOLLOW != 0 { c.s.vfs.lstat(&path)? } else { c.s.vfs.stat(&path)? };
    if mask & ONLYDIR != 0 && m.file_type != FileType::Dir {
        return Err(Errno::Notdir.into());
    }
    c.s.report_changes();
    let mut watches = w.watches.borrow_mut();
    if let Some((wd, watch)) = watches.iter_mut().find(|(_, w)| w.0 == m.ino) {
        if mask & MASK_CREATE != 0 {
            return Err(Errno::Exist.into());
        }
        watch.1 = if mask & MASK_ADD != 0 { watch.1 | mask } else { mask };
        return Ok(*wd as u64);
    }
    w.last.set(w.last.get() + 1);
    watches.insert(w.last.get(), (m.ino, mask));
    Ok(w.last.get() as u64)
}

pub(super) fn inotify_rm_watch(c: &mut Ctx, a: &Args) -> Ret {
    let f = c.file(a[0])?;
    let Kind::Watcher(w) = &f.kind else { return Err(Errno::Inval.into()) };
    let wd = a[1] as i32;
    c.s.report_changes();
    w.watches.borrow_mut().remove(&wd).ok_or(Errno::Inval)?;
    w.push(wd, IN_IGNORED, 0, "");
    c.s.wake(Chan::Event(w.id));
    Ok(0)
}

/// Whole events that fit the buffer.
pub(super) fn read_events(w: &Watcher, len: usize) -> SysResult<Option<Vec<u8>>> {
    let mut queue = w.queue.borrow_mut();
    let mut out = Vec::new();
    while let Some(e) = queue.front() {
        if out.len() + e.len() > len {
            if out.is_empty() {
                return Err(Errno::Inval);
            }
            break;
        }
        out.extend(queue.pop_front().unwrap_or_default());
    }
    Ok((!out.is_empty()).then_some(out))
}

// ---- locks ----

pub(super) fn flock(c: &mut Ctx, a: &Args) -> Ret {
    const NONBLOCK: u64 = 4;
    let f = c.file(a[0])?;
    let (Kind::File(ino) | Kind::Dir(ino, _)) = f.kind else { return Err(Errno::Inval.into()) };
    let kind = a[1] & !NONBLOCK;
    let lock = Lock { ino, whole: true, owner: Owner::of(&f), exclusive: kind == 2, start: 0, end: u64::MAX };
    match kind {
        8 => c.s.set_lock(lock, false),
        1 | 2 => {
            if c.s.lock_conflict(&lock).is_some() {
                return Err(if a[1] & NONBLOCK != 0 { Errno::Again.into() } else { Stop::Wait(vec![Chan::Lock]) });
            }
            c.s.set_lock(lock, true);
        }
        _ => return Err(Errno::Inval.into()),
    }
    Ok(0)
}

/// `F_GETLK`, `F_SETLK` and `F_SETLKW`, and the same for open files.
pub(super) fn record_lock(c: &mut Ctx, f: &Rc<OpenFile>, cmd: u32, at: u64) -> Ret {
    let (get, wait, by_file) = match cmd {
        5 => (true, false, false),
        6 => (false, false, false),
        7 => (false, true, false),
        36 => (true, false, true),
        37 => (false, false, true),
        38 => (false, true, true),
        _ => return Err(Errno::Inval.into()),
    };
    let Kind::File(ino) = f.kind else { return Err(Errno::Inval.into()) };
    let mut b = c.mem().read_bytes(at, 32)?;
    let short = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let long = |i: usize| i64::from_le_bytes(b[i..i + 8].try_into().unwrap());
    let (kind, whence, offset, len) = (short(0), short(2), long(8), long(16));
    if by_file && b[24..28] != [0; 4] {
        return Err(Errno::Inval.into());
    }
    let base = match whence {
        0 => 0,
        1 => f.pos.get() as i64,
        2 => c.s.vfs.size(ino)? as i64,
        _ => return Err(Errno::Inval.into()),
    };
    let first = base.checked_add(offset).ok_or(Errno::Inval)?;
    // A negative length counts back from the start, and zero means to the end.
    let (start, end) = if len < 0 { (first + len, first as u64) } else { (first, (first + len) as u64) };
    let end = if len == 0 { u64::MAX } else { end };
    if start < 0 || kind > 2 {
        return Err(Errno::Inval.into());
    }
    let owner = if by_file { Owner::of(f) } else { Owner::Process(c.t.pid) };
    let lock = Lock { ino, whole: false, owner, exclusive: kind == 1, start: start as u64, end };
    if get {
        match c.s.lock_conflict(&lock) {
            None => b[..2].copy_from_slice(&2u16.to_le_bytes()),
            Some(l) => {
                let len = if l.end == u64::MAX { 0 } else { l.end - l.start };
                let pid = if let Owner::Process(pid) = l.owner { pid as i32 } else { -1 };
                b[..2].copy_from_slice(&(l.exclusive as u16).to_le_bytes());
                b[2..4].fill(0);
                b[8..16].copy_from_slice(&l.start.to_le_bytes());
                b[16..24].copy_from_slice(&len.to_le_bytes());
                b[24..28].copy_from_slice(&pid.to_le_bytes());
            }
        }
        c.mem().write_bytes(at, &b)?;
        return Ok(0);
    }
    if kind != 2 {
        if (kind == 0 && !f.can_read()) || (kind == 1 && !f.can_write()) {
            return Err(Errno::Badf.into());
        }
        if c.s.lock_conflict(&lock).is_some() {
            return Err(if wait { Stop::Wait(vec![Chan::Lock]) } else { Errno::Again.into() });
        }
    }
    c.s.set_lock(lock, kind != 2);
    Ok(0)
}
