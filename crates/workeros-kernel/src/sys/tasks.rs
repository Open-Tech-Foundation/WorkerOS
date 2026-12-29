//! Processes, threads and system information.

use super::*;
use crate::elf::LoadError;
use crate::file::Chan;
use crate::signal::{Action, Info, SIGCHLD, SIGCONT};
use crate::system::{STACK_SIZE, UID};

const CLONE_VM: u64 = 0x100;
const CLONE_FS: u64 = 0x200;
const CLONE_FILES: u64 = 0x400;
const CLONE_SIGHAND: u64 = 0x800;
const CLONE_VFORK: u64 = 0x4000;
const CLONE_THREAD: u64 = 0x1_0000;
const CLONE_SYSVSEM: u64 = 0x4_0000;
const CLONE_SETTLS: u64 = 0x8_0000;
const CLONE_PARENT_SETTID: u64 = 0x10_0000;
const CLONE_CHILD_CLEARTID: u64 = 0x20_0000;
const CLONE_DETACHED: u64 = 0x40_0000;
const CLONE_CHILD_SETTID: u64 = 0x100_0000;

pub(super) fn clone(c: &mut Ctx, a: &Args) -> Ret {
    if let Some(child) = c.t.vfork {
        // Repeated: the child exists, and we wait until it stops using our memory.
        let using = c.s.procs.get(&child).is_some_and(|p| p.status.is_none() && !p.executed);
        if using {
            return Err(Stop::Wait(vec![Chan::Vfork(child)]));
        }
        c.t.vfork = None;
        return Ok(child as u64);
    }
    let [flags, stack, parent_tid, tls, child_tid, _] = *a;
    const SHARED: u64 = CLONE_VM | CLONE_FS | CLONE_FILES | CLONE_SIGHAND;
    const EXTRAS: u64 = CLONE_SYSVSEM
        | CLONE_SETTLS
        | CLONE_PARENT_SETTID
        | CLONE_CHILD_CLEARTID
        | CLONE_DETACHED
        | CLONE_CHILD_SETTID;
    let signal = (flags & 0xff) as u8;
    let kind = flags & !(EXTRAS | 0xff);
    // The combinations programs use: a thread, `fork`, and `vfork` or `posix_spawn`.
    let thread = kind == SHARED | CLONE_THREAD;
    if signal > 64 || !(thread || kind == 0 || kind == CLONE_VFORK || kind == CLONE_VM | CLONE_VFORK) {
        return Err(Errno::Inval.into());
    }
    if c.s.threads.len() + 1 >= c.s.config.max_threads {
        return Err(Errno::Again.into());
    }
    let id = c.s.new_id();
    let pid = c.t.pid;
    let mut t = Thread::new(id, if thread { pid } else { id });
    t.cpu = c.t.cpu.clone();
    t.cpu.clear_exclusive();
    t.cpu.executed = 0;
    t.cpu.s.x[0] = 0;
    t.mask = c.t.mask;
    t.name = c.t.name.clone();
    if stack != 0 {
        t.cpu.s.sp = stack;
    }
    if flags & CLONE_SETTLS != 0 {
        t.cpu.s.tpidr = tls;
    }
    if flags & CLONE_CHILD_CLEARTID != 0 {
        t.clear_tid = child_tid;
    }
    if flags & CLONE_PARENT_SETTID != 0 {
        c.mem().write_u32(parent_tid, id)?;
    }
    if thread {
        if flags & CLONE_CHILD_SETTID != 0 {
            c.mem().write_u32(child_tid, id)?;
        }
        c.p().threads += 1;
        c.s.add_thread(t);
        return Ok(id as u64);
    }

    if flags & CLONE_VM == 0 || stack == 0 {
        t.alt = c.t.alt;
    }
    let space = if flags & CLONE_VM != 0 {
        let space = c.p().space;
        c.s.share_space(space);
        space
    } else {
        let copy = c.mem().fork();
        c.s.add_space(copy)
    };
    let p = c.p();
    let child = p.fork(pid, p.pgid, space, signal);
    c.s.procs.insert(id, child);
    if flags & CLONE_CHILD_SETTID != 0 {
        let _ = c.s.memory(id).write_u32(child_tid, id);
    }
    c.s.add_thread(t);
    if flags & CLONE_VFORK != 0 {
        c.t.vfork = Some(id);
        return Err(Stop::Wait(vec![Chan::Vfork(id)]));
    }
    Ok(id as u64)
}

pub(super) fn execve(c: &mut Ctx, a: &Args) -> Ret {
    /// Bytes of arguments and environment together.
    const ARG_MAX: usize = 1 << 21;
    let name = c.text(a[0])?;
    c.path(-100i64 as u64, a[0])?;
    let cwd = c.p().cwd.clone();
    let mut total = 0;
    let mut list = |c: &mut Ctx, at: u64| -> SysResult<Vec<Vec<u8>>> {
        let mut out = Vec::new();
        if at == 0 {
            return Ok(out);
        }
        loop {
            let s = c.mem().read_u64(at.wrapping_add(out.len() as u64 * 8))?;
            if s == 0 {
                return Ok(out);
            }
            let s = c.mem().read_cstr(s, ARG_MAX / 16).map_err(|e| if e == Errno::Nametoolong { Errno::Toobig } else { e })?;
            total += s.len() + 9;
            if total > ARG_MAX {
                return Err(Errno::Toobig);
            }
            out.push(s);
        }
    };
    let mut argv = list(c, a[1])?;
    let env = list(c, a[2])?;
    if argv.is_empty() {
        argv.push(Vec::new());
    }
    let image = c.s.load_image(&cwd, &name, argv, &env, c.host).map_err(|e| match e {
        LoadError::Memory(e) => e.into(),
        LoadError::NotLoaded => Stop::Wait(vec![Chan::Storage]),
        _ => Stop::Error(Errno::Noexec),
    })?;

    // From here on the old program is gone.
    let pid = c.t.pid;
    c.s.threads.retain(|_, t| t.pid != pid);
    let Some(mut p) = c.s.procs.remove(&pid) else {
        image.discard(&mut c.s.pool);
        return Err(Stop::Gone);
    };
    c.t.tid = pid;
    p.threads = 1;
    p.executed = true;
    for act in &mut p.actions {
        // Ignored signals stay ignored; handlers no longer exist.
        *act = Action { handler: (act.handler == 1) as u64, ..Default::default() };
    }
    let closed = p.files.drain(true);
    c.s.become_image(&mut p, c.t, image);
    c.s.procs.insert(pid, p);
    closed.into_iter().for_each(|f| c.s.close_for(pid, f));
    c.s.wake(Chan::Vfork(pid));
    Err(Stop::Resume)
}

pub(super) fn exit(c: &mut Ctx, a: &Args) -> Ret {
    let status = (a[0] as u32 & 0xff) << 8;
    c.s.end_thread(c.t, status, c.host);
    Err(Stop::Gone)
}
pub(super) fn exit_group(c: &mut Ctx, a: &Args) -> Ret {
    c.s.end_process(c.t.pid, (a[0] as u32 & 0xff) << 8, String::new(), c.host);
    Err(Stop::Gone)
}

const WNOHANG: u32 = 1;
const WSTOPPED: u32 = 2;
const WEXITED: u32 = 4;
const WCONTINUED: u32 = 8;
const WNOWAIT: u32 = 0x100_0000;
const ANY_KIND: u32 = 0xe000_0000; // __WNOTHREAD, __WALL, __WCLONE

/// Find a child with something to report: its id, status and CPU time. `which` is
/// as for `wait4`. Collects the report unless `WNOWAIT` is given.
fn wait_child(c: &mut Ctx, which: i32, options: u32) -> Result<Option<(u32, u32, u64)>, Stop> {
    let (own, own_group) = (c.t.pid, c.p().pgid);
    let wanted = |id: u32, group: u32| match which {
        -1 => true,
        0 => group == own_group,
        pid @ 1.. => id == pid as u32,
        g => group == g.unsigned_abs(),
    };
    let mut any = false;
    let mut found = None;
    for (id, p) in c.s.procs.iter().filter(|(id, p)| p.ppid == own && wanted(**id, p.pgid)) {
        any = true;
        let ended = p.status.filter(|_| options & WEXITED != 0);
        let news = p.news.filter(|n| options & if *n == 0xffff { WCONTINUED } else { WSTOPPED } != 0);
        if let Some(status) = ended.or(news) {
            found = Some((*id, status, ended.is_some(), p.cpu_ns + p.children_ns));
            break;
        }
    }
    let Some((id, status, ended, cpu)) = found else {
        return match any {
            false => Err(Errno::Child.into()),
            true if options & WNOHANG != 0 => Ok(None),
            true => Err(Stop::Wait(vec![Chan::Child(own)])),
        };
    };
    if options & WNOWAIT != 0 {
    } else if ended {
        c.s.procs.remove(&id);
        c.p().children_ns += cpu;
    } else if let Some(p) = c.s.procs.get_mut(&id) {
        p.news = None;
    }
    Ok(Some((id, status, cpu)))
}

pub(super) fn wait4(c: &mut Ctx, a: &Args) -> Ret {
    let options = a[2] as u32;
    if options & !(WNOHANG | WSTOPPED | WCONTINUED | ANY_KIND) != 0 {
        return Err(Errno::Inval.into());
    }
    if (a[1] != 0 && !c.mem().can_write(a[1], 4)) || (a[3] != 0 && !c.mem().can_write(a[3], 144)) {
        return Err(Errno::Fault.into());
    }
    let Some((id, status, cpu)) = wait_child(c, a[0] as i32, options | WEXITED)? else { return Ok(0) };
    if a[1] != 0 {
        c.mem().write_u32(a[1], status)?;
    }
    if a[3] != 0 {
        c.mem().write_bytes(a[3], &rusage(cpu))?;
    }
    Ok(id as u64)
}

pub(super) fn waitid(c: &mut Ctx, a: &Args) -> Ret {
    let (id, options) = (a[1] as i32, a[3] as u32);
    let which = match a[0] as u32 {
        0 => -1,
        1 if id > 0 => id,
        2 if id == 0 => 0,
        2 if id > 1 => -id,
        _ => return Err(Errno::Inval.into()),
    };
    const KINDS: u32 = WEXITED | WSTOPPED | WCONTINUED;
    if options & !(KINDS | WNOHANG | WNOWAIT | ANY_KIND) != 0 || options & KINDS == 0 {
        return Err(Errno::Inval.into());
    }
    if (a[2] != 0 && !c.mem().can_write(a[2], 128)) || (a[4] != 0 && !c.mem().can_write(a[4], 144)) {
        return Err(Errno::Fault.into());
    }
    let found = wait_child(c, which, options)?;
    let mut info = [0; 128];
    if let Some((child, status, cpu)) = found {
        // CLD_EXITED, CLD_KILLED, CLD_STOPPED, CLD_CONTINUED
        let (code, value) = match (status, status & 0x7f) {
            (0xffff, _) => (6, SIGCONT as u32),
            (_, 0x7f) => (5, status >> 8),
            (_, 0) => (1, status >> 8),
            (_, signal) => (2, signal),
        };
        let mut i = Info::from_process(code, child, UID);
        i.fields[1] = value as u64;
        info = i.to_bytes(SIGCHLD);
        if a[4] != 0 {
            c.mem().write_bytes(a[4], &rusage(cpu))?;
        }
    }
    if a[2] != 0 {
        c.mem().write_bytes(a[2], &info)?;
    }
    Ok(0)
}

// ---- identity ----

pub(super) fn getpid(c: &mut Ctx, _: &Args) -> Ret {
    Ok(c.t.pid as u64)
}
pub(super) fn gettid(c: &mut Ctx, _: &Args) -> Ret {
    Ok(c.t.tid as u64)
}
pub(super) fn getppid(c: &mut Ctx, _: &Args) -> Ret {
    Ok(c.p().ppid as u64)
}
pub(super) fn set_tid_address(c: &mut Ctx, a: &Args) -> Ret {
    c.t.clear_tid = a[0];
    Ok(c.t.tid as u64)
}
pub(super) fn getuid(_: &mut Ctx, _: &Args) -> Ret {
    Ok(UID as u64)
}
pub(super) fn geteuid(_: &mut Ctx, _: &Args) -> Ret {
    Ok(UID as u64)
}
pub(super) fn getgid(_: &mut Ctx, _: &Args) -> Ret {
    Ok(UID as u64)
}
pub(super) fn getegid(_: &mut Ctx, _: &Args) -> Ret {
    Ok(UID as u64)
}

/// The process a call names, where 0 means the caller.
fn named(c: &mut Ctx, pid: u64) -> SysResult<u32> {
    let pid = if pid as u32 == 0 { c.t.pid } else { pid as u32 };
    if c.s.procs.contains_key(&pid) { Ok(pid) } else { Err(Errno::Srch) }
}
pub(super) fn getpgid(c: &mut Ctx, a: &Args) -> Ret {
    let pid = named(c, a[0])?;
    Ok(c.s.procs[&pid].pgid as u64)
}
pub(super) fn getsid(c: &mut Ctx, a: &Args) -> Ret {
    let pid = named(c, a[0])?;
    Ok(c.s.procs[&pid].sid as u64)
}
pub(super) fn setpgid(c: &mut Ctx, a: &Args) -> Ret {
    let pid = named(c, a[0])?;
    if (a[1] as i32) < 0 {
        return Err(Errno::Inval.into());
    }
    let group = if a[1] as u32 == 0 { pid } else { a[1] as u32 };
    let (own, sid) = (c.t.pid, c.p().sid);
    let p = &c.s.procs[&pid];
    if pid != own && p.ppid != own {
        return Err(Errno::Srch.into());
    }
    if pid != own && p.executed {
        return Err(Errno::Acces.into());
    }
    let exists = group == pid || c.s.procs.values().any(|q| q.pgid == group && q.sid == sid);
    if p.sid == pid || p.sid != sid || !exists {
        return Err(Errno::Perm.into());
    }
    if let Some(p) = c.s.procs.get_mut(&pid) {
        p.pgid = group;
    }
    Ok(0)
}
pub(super) fn setsid(c: &mut Ctx, _: &Args) -> Ret {
    let pid = c.t.pid;
    if c.s.procs.values().any(|p| p.pgid == pid) {
        return Err(Errno::Perm.into());
    }
    let p = c.p();
    (p.sid, p.pgid, p.terminal) = (pid, pid, None);
    Ok(pid as u64)
}

// ---- resources ----

fn rusage(cpu_ns: u64) -> Vec<u8> {
    // User time only: the kernel's own share is not measured separately.
    let us = cpu_ns / 1000;
    let mut b = [us / 1_000_000, us % 1_000_000].map(u64::to_le_bytes).concat();
    b.resize(144, 0);
    b
}
pub(super) fn getrusage(c: &mut Ctx, a: &Args) -> Ret {
    let ns = match a[0] as i32 {
        0 | 1 => c.p().cpu_ns,
        -1 => c.p().children_ns,
        _ => return Err(Errno::Inval.into()),
    };
    c.mem().write_bytes(a[1], &rusage(ns))?;
    Ok(0)
}
pub(super) fn times(c: &mut Ctx, a: &Args) -> Ret {
    const TICK: u64 = 10_000_000;
    if a[0] != 0 {
        let (own, children) = (c.p().cpu_ns / TICK, c.p().children_ns / TICK);
        let b = [own, 0, children, 0].map(u64::to_le_bytes).concat();
        c.mem().write_bytes(a[0], &b)?;
    }
    Ok(c.host.monotonic() / TICK)
}

pub(super) fn prlimit64(c: &mut Ctx, a: &Args) -> Ret {
    const STACK: u64 = 3;
    const NPROC: u64 = 6;
    const NOFILE: u64 = 7;
    if a[0] as u32 != 0 && a[0] as u32 != c.t.pid {
        return Err(Errno::Perm.into());
    }
    if a[1] > 15 {
        return Err(Errno::Inval.into());
    }
    let current = match a[1] {
        STACK => STACK_SIZE,
        NOFILE => c.p().max_files as u64,
        NPROC => c.s.config.max_threads as u64,
        _ => u64::MAX,
    };
    let hard = if a[1] == NOFILE { c.s.config.max_files as u64 } else { current };
    if a[2] != 0 {
        let (soft, max) = (c.mem().read_u64(a[2])?, c.mem().read_u64(a[2] + 8)?);
        if soft > max {
            return Err(Errno::Inval.into());
        }
        if a[1] == NOFILE && soft <= hard {
            c.p().max_files = soft as usize;
        } else if soft != current {
            return Err(Errno::Perm.into());
        }
    }
    if a[3] != 0 {
        c.mem().write_bytes(a[3], &[current, hard].map(u64::to_le_bytes).concat())?;
    }
    Ok(0)
}

pub(super) fn prctl(c: &mut Ctx, a: &Args) -> Ret {
    match a[0] as u32 {
        15 => {
            let mut name = Vec::new();
            while name.len() < 15 {
                match c.mem().read_bytes(a[1] + name.len() as u64, 1)?[0] {
                    0 => break,
                    b => name.push(b),
                }
            }
            c.t.name = name;
        }
        16 => {
            let mut b = c.t.name.clone();
            b.resize(16, 0);
            c.mem().write_bytes(a[1], &b)?;
        }
        _ => return Err(Errno::Inval.into()),
    }
    Ok(0)
}

/// The one user has no privileges.
pub(super) fn capget(c: &mut Ctx, a: &Args) -> Ret {
    const VERSION_3: u32 = 0x2008_0522;
    let words = match c.mem().read_u32(a[0])? {
        0x1998_0330 => 3,
        0x2007_1026 | VERSION_3 => 6,
        _ => {
            c.mem().write_u32(a[0], VERSION_3)?;
            return if a[1] == 0 { Ok(0) } else { Err(Errno::Inval.into()) };
        }
    };
    let pid = c.mem().read_u32(a[0] + 4)?;
    if pid != 0 && !c.s.procs.contains_key(&pid) {
        return Err(Errno::Srch.into());
    }
    if a[1] != 0 {
        c.mem().write_bytes(a[1], &vec![0; words * 4])?;
    }
    Ok(0)
}

pub(super) fn sysinfo(c: &mut Ctx, a: &Args) -> Ret {
    let (total, used) = (c.s.config.max_memory, c.s.memory_used());
    let uptime = c.host.monotonic() / 1_000_000_000;
    let mut b = [uptime, 0, 0, 0, total, total - used, 0, 0, 0, 0].map(u64::to_le_bytes).concat();
    b.extend((c.s.procs.len() as u64).to_le_bytes());
    b.extend([0; 16]);
    b.extend(1u64.to_le_bytes()); // the unit is one byte
    c.mem().write_bytes(a[0], &b)?;
    Ok(0)
}

/// Every thread has the ordinary policy, which has only priority 0.
pub(super) fn sched_getscheduler(c: &mut Ctx, a: &Args) -> Ret {
    known_thread(c, a[0])
}
pub(super) fn sched_getparam(c: &mut Ctx, a: &Args) -> Ret {
    known_thread(c, a[0])?;
    c.mem().write_u32(a[1], 0)?;
    Ok(0)
}
fn known_thread(c: &mut Ctx, tid: u64) -> Ret {
    let tid = tid as u32;
    if tid == 0 || tid == c.t.tid || c.s.threads.contains_key(&tid) { Ok(0) } else { Err(Errno::Srch.into()) }
}
pub(super) fn sched_get_priority_max(_: &mut Ctx, a: &Args) -> Ret {
    match a[0] {
        1 | 2 => Ok(99),
        0 | 3 | 5 => Ok(0),
        _ => Err(Errno::Inval.into()),
    }
}
pub(super) fn sched_get_priority_min(_: &mut Ctx, a: &Args) -> Ret {
    match a[0] {
        1 | 2 => Ok(1),
        0 | 3 | 5 => Ok(0),
        _ => Err(Errno::Inval.into()),
    }
}

pub(super) fn sched_yield(_: &mut Ctx, _: &Args) -> Ret {
    Ok(0)
}
pub(super) fn sched_getaffinity(c: &mut Ctx, a: &Args) -> Ret {
    if a[1] < 8 || !a[1].is_multiple_of(8) {
        return Err(Errno::Inval.into());
    }
    // One CPU until M6.
    c.mem().write_bytes(a[2], &1u64.to_le_bytes())?;
    Ok(8)
}

pub(super) fn getrandom(c: &mut Ctx, a: &Args) -> Ret {
    if a[2] & !7 != 0 {
        return Err(Errno::Inval.into());
    }
    let mut buf = vec![0; a[1].min(IO_CHUNK) as usize];
    c.host.random(&mut buf);
    c.mem().write_bytes(a[0], &buf)?;
    Ok(buf.len() as u64)
}

pub(super) fn uname(c: &mut Ctx, a: &Args) -> Ret {
    let mut b = Vec::with_capacity(390);
    for s in ["Linux", "workeros", concat!("6.1.0-workeros-", env!("CARGO_PKG_VERSION")), "#1", "aarch64", "(none)"] {
        b.extend_from_slice(s.as_bytes());
        b.resize(b.len().next_multiple_of(65), 0);
    }
    c.mem().write_bytes(a[0], &b)?;
    Ok(0)
}
