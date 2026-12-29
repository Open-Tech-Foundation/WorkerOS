//! Sending and handling signals.

use super::*;
use crate::signal::{self, Action, AltStack, Info, UNBLOCKABLE};
use crate::system::UID;

const SI_USER: i32 = 0;
const SI_TKILL: i32 = -6;

fn number(v: u64) -> SysResult<u8> {
    if v as u32 <= 64 { Ok(v as u8) } else { Err(Errno::Inval) }
}

pub(super) fn kill(c: &mut Ctx, a: &Args) -> Ret {
    let n = number(a[1])?;
    let info = Info::from_process(SI_USER, c.t.pid, UID);
    let own_group = c.p().pgid;
    let found = match a[0] as i32 {
        pid @ 1.. => {
            let there = c.s.procs.contains_key(&(pid as u32));
            if there && n != 0 {
                c.s.signal_process(pid as u32, n, info);
            }
            there
        }
        0 => c.s.signal_group(own_group, n, info) > 0,
        -1 => {
            let own = c.t.pid;
            let others: Vec<u32> = c.s.procs.keys().copied().filter(|p| *p != own && *p != 1).collect();
            for pid in &others {
                if n != 0 {
                    c.s.signal_process(*pid, n, info);
                }
            }
            !others.is_empty()
        }
        group => c.s.signal_group(group.unsigned_abs(), n, info) > 0,
    };
    if found { Ok(0) } else { Err(Errno::Srch.into()) }
}

fn to_thread(c: &mut Ctx, pid: Option<u32>, tid: u32, n: u8) -> Ret {
    let info = Info::from_process(SI_TKILL, c.t.pid, UID);
    if tid == c.t.tid && pid.is_none_or(|p| p == c.t.pid) {
        if n != 0 {
            c.t.pending.add(n, info);
        }
        return Ok(0);
    }
    let there = c.s.threads.get(&tid).is_some_and(|t| pid.is_none_or(|p| p == t.pid));
    if !there {
        return Err(Errno::Srch.into());
    }
    if n != 0 {
        c.s.signal_thread(tid, n, info);
    }
    Ok(0)
}
pub(super) fn tkill(c: &mut Ctx, a: &Args) -> Ret {
    let n = number(a[1])?;
    to_thread(c, None, a[0] as u32, n)
}
pub(super) fn tgkill(c: &mut Ctx, a: &Args) -> Ret {
    let n = number(a[2])?;
    to_thread(c, Some(a[0] as u32), a[1] as u32, n)
}

pub(super) fn rt_sigaction(c: &mut Ctx, a: &Args) -> Ret {
    let (n, new, old) = (a[0] as u32 as u64, a[1], a[2]);
    if !(1..=64).contains(&n) || a[3] != 8 {
        return Err(Errno::Inval.into());
    }
    let n = n as u8;
    if new != 0 && signal::bit(n) & UNBLOCKABLE != 0 {
        return Err(Errno::Inval.into());
    }
    let action = if new != 0 { Some(Action::from_bytes(&c.mem().read_bytes(new, 32)?)) } else { None };
    if old != 0 {
        let b = c.p().actions[n as usize - 1].to_bytes();
        c.mem().write_bytes(old, &b)?;
    }
    if let Some(action) = action {
        let ignored = action.handler == 1
            || action.handler == 0 && signal::default_of(n) == signal::Default_::Ignore;
        let p = c.p();
        p.actions[n as usize - 1] = action;
        if ignored {
            p.pending.remove(signal::bit(n));
        }
    }
    Ok(0)
}

pub(super) fn rt_sigprocmask(c: &mut Ctx, a: &Args) -> Ret {
    if a[3] != 8 {
        return Err(Errno::Inval.into());
    }
    let old = c.t.mask;
    if a[1] != 0 {
        let set = c.mem().read_u64(a[1])?;
        let mask = match a[0] as u32 {
            0 => old | set,
            1 => old & !set,
            2 => set,
            _ => return Err(Errno::Inval.into()),
        };
        c.t.mask = mask & !UNBLOCKABLE;
    }
    if a[2] != 0 {
        c.mem().write_bytes(a[2], &old.to_le_bytes())?;
    }
    Ok(0)
}

pub(super) fn rt_sigpending(c: &mut Ctx, a: &Args) -> Ret {
    let set = (c.t.pending.set | c.p().pending.set) & c.t.mask;
    c.mem().write_bytes(a[0], &set.to_le_bytes())?;
    Ok(0)
}

pub(super) fn rt_sigsuspend(c: &mut Ctx, a: &Args) -> Ret {
    if a[1] != 8 {
        return Err(Errno::Inval.into());
    }
    let mask = c.mem().read_u64(a[0])? & !UNBLOCKABLE;
    c.t.saved_mask.get_or_insert(c.t.mask);
    c.t.mask = mask;
    // Only a handler ends this call.
    Err(Stop::Wait(Vec::new()))
}

pub(super) fn rt_sigreturn(c: &mut Ctx, _: &Args) -> Ret {
    let mut mem = c.s.memory(c.t.pid);
    match signal::leave(&mut c.t.cpu.s, &mut mem) {
        Ok(mask) => {
            c.t.mask = mask;
            c.t.cpu.clear_exclusive();
            Err(Stop::Resume)
        }
        Err(_) => {
            let why = format!("SIGSEGV: damaged signal frame (pid {})", c.t.pid);
            c.s.end_process(c.t.pid, signal::SIGSEGV as u32, why, c.host);
            Err(Stop::Gone)
        }
    }
}

pub(super) fn sigaltstack(c: &mut Ctx, a: &Args) -> Ret {
    const DISABLE: u32 = 2;
    const MINSIGSTKSZ: u64 = 5120;
    let old = c.t.alt.to_bytes(c.t.cpu.s.sp);
    let new = if a[0] != 0 { Some(c.mem().read_bytes(a[0], 24)?) } else { None };
    if let Some(new) = new {
        if c.t.alt.contains(c.t.cpu.s.sp) {
            return Err(Errno::Perm.into());
        }
        let word = |i: usize| u64::from_le_bytes(new[i * 8..i * 8 + 8].try_into().unwrap());
        c.t.alt = match word(1) as u32 {
            DISABLE => AltStack::default(),
            0 if word(2) >= MINSIGSTKSZ => AltStack { sp: word(0), size: word(2) },
            0 => return Err(Errno::Nomem.into()),
            _ => return Err(Errno::Inval.into()),
        };
    }
    if a[1] != 0 {
        c.mem().write_bytes(a[1], &old)?;
    }
    Ok(0)
}
