//! Waiting: poll, select, epoll, futexes, sleeping and clocks.

use super::*;
use crate::file::*;
use crate::signal::UNBLOCKABLE;

const FOREVER: u64 = u64::MAX;

/// Start or continue this call's time limit. Returns whether it has passed.
pub(super) fn expired(c: &mut Ctx, ns: u64) -> bool {
    let now = c.host.monotonic();
    if ns == FOREVER {
        return false;
    }
    now >= *c.t.deadline.get_or_insert(now.saturating_add(ns))
}

/// Use another signal mask until the call ends.
fn borrow_mask(c: &mut Ctx, at: u64, size: u64) -> SysResult<()> {
    if at != 0 {
        if size != 8 {
            return Err(Errno::Inval);
        }
        let mask = c.mem().read_u64(at)? & !UNBLOCKABLE;
        c.t.saved_mask.get_or_insert(c.t.mask);
        c.t.mask = mask;
    }
    Ok(())
}

/// Readiness of descriptors, for the calls that check many.
fn poll_one(c: &mut Ctx, fd: i32, want: u32, chans: &mut Vec<Chan>) -> u32 {
    if fd < 0 {
        return 0;
    }
    let Ok(f) = c.file(fd as u64) else { return POLLNVAL };
    f.channels(chans);
    f.ready(c.host.input_ready()) & (want | POLLERR | POLLHUP)
}

pub(super) fn ppoll(c: &mut Ctx, a: &Args) -> Ret {
    if a[1] > c.p().max_files as u64 {
        return Err(Errno::Inval.into());
    }
    let mut fds = c.mem().read_bytes(a[0], a[1] as usize * 8)?;
    let limit = if a[2] == 0 { FOREVER } else { read_timespec(c, a[2])? };
    borrow_mask(c, a[3], a[4])?;
    let (mut ready, mut chans) = (0, Vec::new());
    for e in fds.chunks_mut(8) {
        let fd = i32::from_le_bytes(e[..4].try_into().unwrap());
        let want = u16::from_le_bytes([e[4], e[5]]) as u32;
        let got = poll_one(c, fd, want, &mut chans) as u16;
        e[6..].copy_from_slice(&got.to_le_bytes());
        ready += (got != 0) as u64;
    }
    if ready == 0 && !expired(c, limit) {
        return Err(Stop::Wait(chans));
    }
    c.mem().write_bytes(a[0], &fds)?;
    Ok(ready)
}

pub(super) fn pselect6(c: &mut Ctx, a: &Args) -> Ret {
    let n = a[0] as i32;
    if n < 0 || n as usize > 1024 {
        return Err(Errno::Inval.into());
    }
    let size = (n as usize).div_ceil(64) * 8;
    let limit = if a[4] == 0 { FOREVER } else { read_timespec(c, a[4])? };
    if a[5] != 0 {
        let (at, size) = (c.mem().read_u64(a[5])?, c.mem().read_u64(a[5] + 8)?);
        borrow_mask(c, at, size)?;
    }
    let mut sets = Vec::new();
    for at in &a[1..4] {
        sets.push(if *at == 0 { vec![0; size] } else { c.mem().read_bytes(*at, size)? });
    }
    let mut out = vec![vec![0u8; size]; 3];
    let (mut ready, mut chans) = (0, Vec::new());
    for fd in 0..n {
        let (byte, bit) = (fd as usize / 8, 1u8 << (fd % 8));
        let wants = [POLLIN, POLLOUT, 0];
        for k in 0..3 {
            if sets[k][byte] & bit == 0 {
                continue;
            }
            let got = poll_one(c, fd, wants[k], &mut chans);
            if got & POLLNVAL != 0 {
                return Err(Errno::Badf.into());
            }
            // A closed pipe is readable (end of file) and a broken one writable.
            if got != 0 && k < 2 && (k == 0 || got & (POLLOUT | POLLERR) != 0) {
                out[k][byte] |= bit;
                ready += 1;
            }
        }
    }
    if ready == 0 && !expired(c, limit) {
        return Err(Stop::Wait(chans));
    }
    for (at, set) in a[1..4].iter().zip(&out) {
        if *at != 0 {
            c.mem().write_bytes(*at, set)?;
        }
    }
    Ok(ready)
}

const EPOLLEXCLUSIVE: u32 = 1 << 28;
const EPOLLWAKEUP: u32 = 1 << 29;
const EPOLLONESHOT: u32 = 1 << 30;
const EPOLLET: u32 = 1 << 31;

pub(super) fn epoll_ctl(c: &mut Ctx, a: &Args) -> Ret {
    let set = c.file(a[0])?;
    let f = c.file(a[2])?;
    let Kind::Epoll(set) = &set.kind else { return Err(Errno::Inval.into()) };
    if matches!(f.kind, Kind::Epoll(_)) {
        return Err(Errno::Inval.into()); // nested sets are not supported
    }
    if matches!(f.kind, Kind::File(_) | Kind::Dir(..)) {
        return Err(Errno::Perm.into());
    }
    let fd = a[2] as i32;
    let known = set.borrow().get(&fd).is_some_and(|i| i.file.upgrade().is_some_and(|k| Rc::ptr_eq(&k, &f)));
    let op = a[1] as u32;
    match op {
        2 if known => {
            set.borrow_mut().remove(&fd);
        }
        1 if known => return Err(Errno::Exist.into()),
        1 | 3 if op == 1 || known => {
            let events = c.mem().read_u32(a[3])?;
            let data = c.mem().read_u64(a[3] + 8)?;
            if events & EPOLLEXCLUSIVE != 0 {
                return Err(Errno::Inval.into());
            }
            let i = Interest { file: Rc::downgrade(&f), events: events & !EPOLLWAKEUP, data, seen: None, spent: false };
            set.borrow_mut().insert(fd, i);
        }
        2 | 3 => return Err(Errno::Noent.into()),
        _ => return Err(Errno::Inval.into()),
    }
    Ok(0)
}

pub(super) fn epoll_pwait(c: &mut Ctx, a: &Args) -> Ret {
    let f = c.file(a[0])?;
    let Kind::Epoll(set) = &f.kind else { return Err(Errno::Inval.into()) };
    let max = a[2] as i32;
    if max <= 0 {
        return Err(Errno::Inval.into());
    }
    borrow_mask(c, a[4], a[5])?;
    let ms = a[3] as i32;
    let input = c.host.input_ready();
    let mut out = Vec::new();
    // An entry goes away when its file is closed everywhere.
    set.borrow_mut().retain(|_, i| i.file.strong_count() > 0);
    for i in set.borrow_mut().values_mut().filter(|i| !i.spent) {
        let got = i.current(input);
        let changes = i.file.upgrade().map_or(0, |f| f.changes());
        if got == 0 || (i.events & EPOLLET != 0 && i.seen == Some(changes)) {
            continue;
        }
        if out.len() == max as usize * 16 {
            break;
        }
        i.seen = Some(changes);
        i.spent = i.events & EPOLLONESHOT != 0;
        out.extend_from_slice(&(got as u64).to_le_bytes());
        out.extend_from_slice(&i.data.to_le_bytes());
    }
    if out.is_empty() && !expired(c, if ms < 0 { FOREVER } else { ms as u64 * 1_000_000 }) {
        let mut chans = Vec::new();
        f.channels(&mut chans);
        return Err(Stop::Wait(chans));
    }
    c.mem().write_bytes(a[1], &out)?;
    Ok(out.len() as u64 / 16)
}

pub(super) fn futex(c: &mut Ctx, a: &Args) -> Ret {
    const CLOCK_REALTIME: u32 = 256;
    const PRIVATE: u32 = 128;
    let op = a[1] as u32;
    let (addr, val) = (a[0], a[2] as u32);
    if addr & 3 != 0 {
        return Err(Errno::Inval.into());
    }
    let space = c.p().space;
    let key = c.mem().space.word_key(addr).ok_or(Errno::Fault)?;
    match op & !(PRIVATE | CLOCK_REALTIME) {
        cmd @ (0 | 9) => {
            let bits = if cmd == 9 { a[5] as u32 } else { u32::MAX };
            if bits == 0 {
                return Err(Errno::Inval.into());
            }
            let limit = if a[3] == 0 {
                FOREVER
            } else {
                let t = read_timespec(c, a[3])?;
                // WAIT gives a duration, WAIT_BITSET a time on the chosen clock.
                match (cmd, op & CLOCK_REALTIME != 0) {
                    (0, _) => t,
                    (_, true) => t.saturating_sub(c.host.realtime()),
                    (_, false) => t.saturating_sub(c.host.monotonic()),
                }
            };
            if c.mem().read_u32(addr)? != val {
                return Err(Errno::Again.into());
            }
            if expired(c, limit) {
                return Err(Errno::Timedout.into());
            }
            Err(Stop::WaitWord(key, bits))
        }
        1 => Ok(c.s.wake_word(space, key, val, u32::MAX) as u64),
        10 if a[5] as u32 != 0 => Ok(c.s.wake_word(space, key, val, a[5] as u32) as u64),
        cmd @ (3 | 4) => {
            let to = c.mem().space.word_key(a[4]).ok_or(Errno::Fault)?;
            if cmd == 4 && c.mem().read_u32(addr)? != a[5] as u32 {
                return Err(Errno::Again.into());
            }
            let woken = c.s.wake_word(space, key, val, u32::MAX);
            let moved = c.s.requeue_word(space, key, to, a[3] as u32);
            Ok((woken + moved) as u64)
        }
        10 => Err(Errno::Inval.into()),
        _ => Err(Errno::Nosys.into()),
    }
}

// ---- time ----

fn clock(c: &mut Ctx, id: u64) -> SysResult<u64> {
    Ok(match id as u32 {
        0 | 5 => c.host.realtime(),
        1 | 4 | 6 | 7 => c.host.monotonic(),
        2 | 3 => c.p().cpu_ns,
        _ => return Err(Errno::Inval),
    })
}

pub(super) fn clock_gettime(c: &mut Ctx, a: &Args) -> Ret {
    let ns = clock(c, a[0])?;
    c.mem().write_bytes(a[1], &timespec(ns))?;
    Ok(0)
}
pub(super) fn clock_getres(c: &mut Ctx, a: &Args) -> Ret {
    clock(c, a[0])?;
    if a[1] != 0 {
        c.mem().write_bytes(a[1], &timespec(1))?;
    }
    Ok(0)
}
pub(super) fn gettimeofday(c: &mut Ctx, a: &Args) -> Ret {
    let us = c.host.realtime() / 1000;
    if a[0] != 0 {
        let b = [us / 1_000_000, us % 1_000_000].map(u64::to_le_bytes).concat();
        c.mem().write_bytes(a[0], &b)?;
    }
    if a[1] != 0 {
        c.mem().write_bytes(a[1], &[0; 8])?;
    }
    Ok(0)
}

fn sleep(c: &mut Ctx, ns: u64) -> Ret {
    if expired(c, ns) { Ok(0) } else { Err(Stop::Wait(Vec::new())) }
}
pub(super) fn nanosleep(c: &mut Ctx, a: &Args) -> Ret {
    let ns = read_timespec(c, a[0])?;
    sleep(c, ns)
}
pub(super) fn clock_nanosleep(c: &mut Ctx, a: &Args) -> Ret {
    const ABSOLUTE: u64 = 1;
    if !matches!(a[0], 0 | 1 | 7) {
        return Err(Errno::Inval.into());
    }
    let ns = read_timespec(c, a[2])?;
    let now = clock(c, a[0])?;
    sleep(c, if a[1] & ABSOLUTE != 0 { ns.saturating_sub(now) } else { ns })
}
