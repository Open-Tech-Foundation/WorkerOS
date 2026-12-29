//! Memory mappings.

use super::*;
use crate::file::Kind;
use crate::mm::{page_up, MapKind, Prot, PAGE};
use crate::system::MMAP_TOP;
use crate::vfs::Vfs;

fn prot(v: u64) -> SysResult<Prot> {
    if v & !7 != 0 { Err(Errno::Inval) } else { Ok(Prot(v as u8)) }
}

pub(super) fn mmap(c: &mut Ctx, a: &Args) -> Ret {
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
    let (kind, data) = if flags & ANONYMOUS != 0 {
        (if shared { MapKind::Shared } else { MapKind::Private }, Vec::new())
    } else {
        if off % PAGE != 0 {
            return Err(Errno::Inval.into());
        }
        let f = c.file(fd)?;
        let Kind::File(ino) = f.kind else { return Err(Errno::Nodev.into()) };
        if !f.can_read() {
            return Err(Errno::Acces.into());
        }
        if shared && pr.allows(Prot::WRITE) {
            return Err(Errno::Nodev.into());
        }
        c.load(c.s.vfs.missing_for_read(ino, off, len))?;
        // The file is copied now rather than paged in on demand.
        let mut buf = vec![0; c.s.vfs.size(ino)?.saturating_sub(off).min(len) as usize];
        let n = c.s.vfs.read_at(ino, off, &mut buf)?;
        buf.truncate(n);
        (MapKind::File, buf)
    };
    let mut mem = c.mem();
    let at = if flags & (FIXED | FIXED_NOREPLACE) != 0 {
        if flags & FIXED_NOREPLACE != 0 && !mem.space.is_free(addr, len) {
            return Err(Errno::Exist.into());
        }
        addr
    } else {
        let hint = addr & !(PAGE - 1);
        if hint >= 0x1_0000 && mem.space.is_free(hint, len) {
            hint
        } else {
            mem.space.find_free(len, MMAP_TOP).ok_or(Errno::Nomem)?
        }
    };
    mem.map(at, len, pr, kind)?;
    mem.initialize(at, &data)?;
    Ok(at)
}

pub(super) fn munmap(c: &mut Ctx, a: &Args) -> Ret {
    let len = page_up(a[1]).ok_or(Errno::Inval)?;
    c.mem().unmap(a[0], len)?;
    Ok(0)
}

pub(super) fn mprotect(c: &mut Ctx, a: &Args) -> Ret {
    let len = page_up(a[1]).ok_or(Errno::Nomem)?;
    let pr = prot(a[2])?;
    if len == 0 && a[0].is_multiple_of(PAGE) {
        return Ok(0);
    }
    c.mem().protect(a[0], len, pr)?;
    Ok(0)
}

pub(super) fn madvise(c: &mut Ctx, a: &Args) -> Ret {
    let len = page_up(a[1]).ok_or(Errno::Inval)?;
    if !a[0].is_multiple_of(PAGE) {
        return Err(Errno::Inval.into());
    }
    match a[2] as u32 {
        _ if len == 0 => {}
        4 | 8 => c.mem().discard(a[0], len)?,
        // Hints about access patterns and huge pages: nothing to do.
        0..=3 | 14 | 15 => {
            if !c.mem().space.is_mapped(a[0], a[0].saturating_add(len)) {
                return Err(Errno::Nomem.into());
            }
        }
        _ => return Err(Errno::Inval.into()),
    }
    Ok(0)
}

pub(super) fn brk(c: &mut Ctx, a: &Args) -> Ret {
    let (start, current, want) = (c.p().brk_start, c.p().brk, a[0]);
    // A refused request returns the current break, which is how libc detects it.
    let (Some(old), Some(new)) = (page_up(current), page_up(want)) else {
        return Ok(current);
    };
    if want < start {
        return Ok(current);
    }
    let mut mem = c.mem();
    let done = if new > old {
        if mem.space.is_free(old, new - old) {
            mem.map(old, new - old, Prot::RW, MapKind::Private)
        } else {
            Err(Errno::Nomem)
        }
    } else if new < old {
        mem.unmap(new, old - new)
    } else {
        Ok(())
    };
    if done.is_err() {
        return Ok(current);
    }
    c.p().brk = want;
    Ok(want)
}
