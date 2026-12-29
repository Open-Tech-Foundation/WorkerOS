//! Memory mappings.

use super::*;
use super::files::wait_saved;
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
        if shared && pr.allows(Prot::WRITE) && !f.can_write() {
            return Err(Errno::Acces.into());
        }
        if shared {
            c.load(c.s.vfs.missing_for_read(ino, off, len))?;
            (MapKind::Object(c.s.share_file(ino, off, len)?, off), Vec::new())
        } else if pr.allows(Prot::WRITE) {
            // Copied now, because it will be written.
            c.load(c.s.vfs.missing_for_read(ino, off, len))?;
            c.s.write_back(ino);
            let mut buf = vec![0; c.s.vfs.size(ino)?.saturating_sub(off).min(len) as usize];
            c.s.vfs.read_at(ino, off, &mut buf)?;
            (MapKind::Private, buf)
        } else {
            c.s.write_back(ino);
            (MapKind::File(c.s.keep_open(ino)?, off), Vec::new())
        }
    };
    let copy = flags & ANONYMOUS == 0 && !shared && pr.allows(Prot::WRITE);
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
    if copy {
        mem.set_dirty(at);
    }
    mem.initialize(at, &data)?;
    c.s.close_unmapped();
    Ok(at)
}

pub(super) fn mremap(c: &mut Ctx, a: &Args) -> Ret {
    const MAYMOVE: u64 = 1;
    const FIXED: u64 = 2;
    let [addr, len, new_len, flags, to, _] = *a;
    let len = page_up(len).filter(|l| *l != 0).ok_or(Errno::Inval)?;
    let new_len = page_up(new_len).filter(|l| *l != 0).ok_or(Errno::Inval)?;
    if !addr.is_multiple_of(PAGE) || flags & !(MAYMOVE | FIXED) != 0 || flags & 3 == FIXED {
        return Err(Errno::Inval.into());
    }
    let end = addr.checked_add(len).ok_or(Errno::Inval)?;
    // A shared file mapping needs the contents of the part it grows by.
    let object = c.mem().space.object_at(addr);
    if let Some((o, at)) = object.filter(|_| new_len > len) {
        if let Some(ino) = c.s.file_of(&o) {
            c.load(c.s.vfs.missing_for_read(ino, at, new_len))?;
            c.s.share_file(ino, at, new_len)?;
        }
    }
    let mut mem = c.mem();
    let to = if flags & FIXED != 0 {
        if !to.is_multiple_of(PAGE) || (to < end && addr < to.saturating_add(new_len)) {
            return Err(Errno::Inval.into());
        }
        mem.unmap(to, new_len)?;
        to
    } else if new_len <= len || mem.space.is_free(end, new_len - len) {
        addr
    } else if flags & MAYMOVE != 0 {
        mem.space.find_free(new_len, MMAP_TOP).ok_or(Errno::Nomem)?
    } else {
        return Err(Errno::Nomem.into());
    };
    mem.remap(addr, len, to, new_len)?;
    c.s.close_unmapped();
    Ok(to)
}

pub(super) fn msync(c: &mut Ctx, a: &Args) -> Ret {
    const ASYNC: u64 = 1;
    const INVALIDATE: u64 = 2;
    const SYNC: u64 = 4;
    let len = page_up(a[1]).ok_or(Errno::Nomem)?;
    if !a[0].is_multiple_of(PAGE) || a[2] & !7 != 0 || a[2] & (ASYNC | SYNC) == ASYNC | SYNC {
        return Err(Errno::Inval.into());
    }
    if !c.mem().space.is_mapped(a[0], a[0].saturating_add(len)) {
        return Err(Errno::Nomem.into());
    }
    c.stamp();
    c.s.write_back_all();
    if a[2] & !INVALIDATE == SYNC { wait_saved(c) } else { Ok(0) }
}

pub(super) fn munmap(c: &mut Ctx, a: &Args) -> Ret {
    let len = page_up(a[1]).ok_or(Errno::Inval)?;
    c.mem().unmap(a[0], len)?;
    c.s.close_unmapped();
    Ok(0)
}

pub(super) fn mprotect(c: &mut Ctx, a: &Args) -> Ret {
    let len = page_up(a[1]).ok_or(Errno::Nomem)?;
    let pr = prot(a[2])?;
    if len == 0 && a[0].is_multiple_of(PAGE) {
        return Ok(0);
    }
    if pr.allows(Prot::WRITE) {
        // The kernel writes results into these pages, so they must be there.
        let end = a[0].saturating_add(len);
        for at in c.mem().space.absent_pages(a[0], end) {
            let pid = c.t.pid;
            if !c.s.fill(pid, at)? {
                return Err(Stop::Wait(vec![Chan::Storage]));
            }
        }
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
        advice @ (10 | 11) => c.mem().keep_from_children(a[0], len, advice == 10)?,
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
