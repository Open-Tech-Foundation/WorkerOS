//! Guest memory: mappings, page tables and a software TLB. See `SPEC.md` §5.
//!
//! Frames of real memory live in one [`FramePool`] shared by every process. Each
//! process has an [`AddressSpace`]; a [`Memory`] pairs the two for one access.
//! Pages are allocated on first touch, and `fork` shares them copy-on-write.
//!
//! Pages of files are read when first touched. This module cannot read files, so
//! it reports such a page as absent; the kernel then fills it and repeats what the
//! program did. Filled pages are kept by content and shared by every process.

use crate::errno::{Errno, SysResult};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use crate::hash::Hash;
use crate::vfs::Ino;
use std::rc::Rc;
use workeros_cpu::{Access, Fault, Mem};

pub const PAGE: u64 = 4096;
const OFFSET: u64 = PAGE - 1;
/// End of the 48-bit user address space.
pub const TOP: u64 = 1 << 48;

/// Access rights, with the same bits as `PROT_*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prot(pub u8);
impl Prot {
    pub const NONE: Prot = Prot(0);
    pub const READ: Prot = Prot(1);
    pub const WRITE: Prot = Prot(2);
    pub const EXEC: Prot = Prot(4);
    pub const RW: Prot = Prot(3);
    pub fn allows(self, need: Prot) -> bool {
        self.0 & need.0 == need.0
    }
}

/// Real memory for all processes, with a use count per frame.
pub struct FramePool {
    frames: Vec<Box<[u8; PAGE as usize]>>,
    uses: Vec<u32>,
    free: Vec<u32>,
    max: usize,
    /// Pages of files: the chunk they are from, and the page within it.
    cache: HashMap<PageKey, u32>,
}
/// Names a page of a file by its contents, so it can never be out of date.
pub type PageKey = (Hash, u32);

impl FramePool {
    pub fn new(max_bytes: u64) -> Self {
        FramePool { frames: Vec::new(), uses: Vec::new(), free: Vec::new(), max: (max_bytes / PAGE) as usize, cache: HashMap::new() }
    }
    /// The most memory ever in use, in bytes: freed frames are kept for reuse.
    pub fn peak(&self) -> u64 {
        self.frames.len() as u64 * PAGE
    }
    /// Bytes of real memory in use. Cached pages that no process uses do not count,
    /// because they are given up when memory runs short.
    pub fn used(&self) -> u64 {
        let unused = self.cache.values().filter(|f| self.uses[**f as usize] == 1).count();
        (self.frames.len() - self.free.len() - unused) as u64 * PAGE
    }
    /// A frame with one use. Its contents are zero.
    pub(crate) fn alloc(&mut self) -> Option<u32> {
        if self.free.is_empty() && self.frames.len() >= self.max {
            self.drop_unused();
        }
        if let Some(f) = self.free.pop() {
            self.frames[f as usize].fill(0);
            self.uses[f as usize] = 1;
            return Some(f);
        }
        if self.frames.len() >= self.max {
            return None;
        }
        self.frames.push(Box::new([0; PAGE as usize]));
        self.uses.push(1);
        Some(self.frames.len() as u32 - 1)
    }
    /// Forget cached pages that no process uses.
    fn drop_unused(&mut self) {
        let (uses, free) = (&mut self.uses, &mut self.free);
        self.cache.retain(|_, f| {
            let used = uses[*f as usize] > 1;
            if !used {
                uses[*f as usize] = 0;
                free.push(*f);
            }
            used
        });
    }
    /// One more use of a cached page. `read` provides it if it is not cached.
    fn cached(&mut self, key: PageKey, read: impl FnOnce(&mut [u8])) -> Option<u32> {
        let f = match self.cache.get(&key) {
            Some(f) => *f,
            None => {
                let f = self.alloc()?;
                read(&mut self.frames[f as usize][..]);
                self.cache.insert(key, f);
                f
            }
        };
        self.uses[f as usize] += 1;
        Some(f)
    }
    pub fn page(&self, f: u32) -> &[u8; PAGE as usize] {
        &self.frames[f as usize]
    }
    pub fn page_mut(&mut self, f: u32) -> &mut [u8; PAGE as usize] {
        &mut self.frames[f as usize]
    }
    pub(crate) fn release(&mut self, f: u32) {
        let uses = &mut self.uses[f as usize];
        *uses -= 1;
        if *uses == 0 {
            self.free.push(f);
        }
    }
}

/// Memory mapped `MAP_SHARED`: pages by index, seen by every process that maps it.
pub type Shared = Rc<RefCell<HashMap<u64, u32>>>;

/// Keeps a file open while it is mapped.
#[derive(Debug)]
pub struct MappedFile {
    pub ino: Ino,
    /// Files to close, for the kernel to act on.
    pub closing: Rc<RefCell<Vec<Ino>>>,
}
impl Drop for MappedFile {
    fn drop(&mut self) {
        self.closing.borrow_mut().push(self.ino);
    }
}

#[derive(Debug, Clone)]
struct Area {
    end: u64,
    prot: Prot,
    /// The shared object, and the address its page 0 would have.
    shared: Option<(Shared, u64)>,
    /// The file untouched pages are read from, and the address of its start.
    file: Option<(Rc<MappedFile>, u64)>,
    /// Pages differ from the file, so they cannot be dropped and read again.
    dirty: bool,
    /// Not given to `fork` children.
    keep: bool,
}

/// Identifies a futex word: the same word has the same key in every process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WordKey {
    Private(u64),
    Shared(usize, u64),
}

const TLB: usize = 256;

/// Recent translations for one kind of access.
struct Tlb {
    /// Page number plus one, so zero is empty.
    tag: [u64; TLB],
    frame: [u32; TLB],
}
impl Default for Tlb {
    fn default() -> Self {
        Tlb { tag: [0; TLB], frame: [0; TLB] }
    }
}
impl Tlb {
    #[inline(always)]
    fn find(&self, page: u64) -> Option<usize> {
        let slot = page as usize % TLB;
        (self.tag[slot] == page + 1).then(|| self.frame[slot] as usize)
    }
    fn forget(&mut self, page: u64) {
        let slot = page as usize % TLB;
        if self.tag[slot] == page + 1 {
            self.tag[slot] = 0;
        }
    }
}

/// The mappings and page table of one process.
#[derive(Default)]
pub struct AddressSpace {
    /// Mapped ranges by start address. They never overlap.
    areas: BTreeMap<u64, Area>,
    /// Private pages by page number.
    pages: HashMap<u64, u32>,
    read: Tlb,
    write: Tlb,
    exec: Tlb,
    code_changed: bool,
    out_of_memory: bool,
    /// A page of a file that an access needs: see [`Memory::fill`].
    pub absent: Option<u64>,
}

pub fn page_up(v: u64) -> Option<u64> {
    v.checked_add(OFFSET).map(|v| v & !OFFSET)
}

impl AddressSpace {
    /// Whether executable mappings changed since the last call.
    pub fn take_code_changed(&mut self) -> bool {
        std::mem::take(&mut self.code_changed)
    }

    /// Whether a fault was caused by the memory limit.
    pub fn out_of_memory(&self) -> bool {
        self.out_of_memory
    }

    /// Make `addr` an area boundary, if it is inside an area.
    fn split(&mut self, addr: u64) {
        if let Some((_, a)) = self.areas.range_mut(..addr).next_back() {
            if a.end > addr {
                let tail = a.clone();
                a.end = addr;
                self.areas.insert(addr, tail);
            }
        }
    }

    fn flush(&mut self) {
        self.read.tag.fill(0);
        self.write.tag.fill(0);
        self.exec.tag.fill(0);
    }

    fn area(&self, addr: u64) -> Option<&Area> {
        self.areas.range(..=addr).next_back().map(|(_, a)| a).filter(|a| a.end > addr)
    }

    /// The file and position behind an address.
    pub fn file_at(&self, addr: u64) -> Option<(Ino, u64)> {
        let (f, start) = self.area(addr)?.file.as_ref()?;
        Some((f.ino, (addr & !OFFSET).wrapping_sub(*start)))
    }

    /// The shared object behind an address, and the position in it.
    pub fn object_at(&self, addr: u64) -> Option<(Shared, u64)> {
        let (o, start) = self.area(addr)?.shared.as_ref()?;
        Some((o.clone(), addr.wrapping_sub(*start)))
    }

    /// Pages in a range that are still to be read from their file.
    pub fn absent_pages(&self, addr: u64, end: u64) -> Vec<u64> {
        let areas = self.areas.range(..end).filter(|(_, a)| a.end > addr && a.file.is_some());
        areas
            .flat_map(|(s, a)| (addr.max(*s) / PAGE..end.min(a.end) / PAGE).filter(|p| !self.pages.contains_key(p)))
            .map(|p| p * PAGE)
            .collect()
    }

    /// The mappings, as `/proc/self/maps` shows them.
    pub fn list(&self) -> impl Iterator<Item = (u64, u64, Prot, bool)> + '_ {
        self.areas.iter().map(|(s, a)| (*s, a.end, a.prot, a.shared.is_some()))
    }

    /// Real memory of private mappings, in pages.
    pub fn resident(&self) -> usize {
        self.pages.len()
    }

    pub fn is_mapped(&self, addr: u64, end: u64) -> bool {
        let mut at = addr;
        while at < end {
            match self.area(at) {
                Some(a) => at = a.end,
                None => return false,
            }
        }
        true
    }

    /// Whether nothing is mapped in the range.
    pub fn is_free(&self, addr: u64, len: u64) -> bool {
        match addr.checked_add(len) {
            Some(end) if end <= TOP => !self.areas.range(..end).next_back().is_some_and(|(_, a)| a.end > addr),
            _ => false,
        }
    }

    /// The highest free range of `len` bytes that ends at or below `top`.
    pub fn find_free(&self, len: u64, top: u64) -> Option<u64> {
        let mut end = top;
        for (start, a) in self.areas.range(..top).rev() {
            if a.end.checked_add(len)? <= end {
                break;
            }
            end = end.min(*start);
        }
        // Keep the lowest 64 KiB unmapped, so null pointers fault.
        end.checked_sub(len).filter(|&s| s >= 0x1_0000)
    }

    /// The identity of a word, for futexes.
    pub fn word_key(&self, addr: u64) -> Option<WordKey> {
        Some(match &self.area(addr)?.shared {
            Some((obj, origin)) => WordKey::Shared(Rc::as_ptr(obj) as *const () as usize, addr.wrapping_sub(*origin)),
            None => WordKey::Private(addr),
        })
    }
}

fn check(addr: u64, len: u64) -> SysResult<u64> {
    let end = addr.checked_add(len).ok_or(Errno::Nomem)?;
    if addr & OFFSET != 0 || len == 0 || len & OFFSET != 0 {
        return Err(Errno::Inval);
    }
    if end > TOP { Err(Errno::Nomem) } else { Ok(end) }
}

/// Split a range into per-page pieces: (address, offset in buffer, length).
fn pieces(addr: u64, len: usize) -> impl Iterator<Item = (u64, usize, usize)> {
    let mut done = 0;
    std::iter::from_fn(move || {
        if done == len {
            return None;
        }
        let a = addr.wrapping_add(done as u64);
        let n = ((PAGE - (a & OFFSET)) as usize).min(len - done);
        let piece = (a, done, n);
        done += n;
        Some(piece)
    })
}

/// How a new mapping behaves.
#[derive(Debug, Clone)]
pub enum MapKind {
    Private,
    /// Stays shared with children after `fork`.
    Shared,
    /// Part of an object that others may have mapped too, from this position.
    Object(Shared, u64),
    /// Private pages of a file from this position, read when first touched.
    File(Rc<MappedFile>, u64),
}

/// One process's memory, ready for use.
pub struct Memory<'a> {
    pub space: &'a mut AddressSpace,
    pub pool: &'a mut FramePool,
}

impl Memory<'_> {
    /// Map zeroed memory, replacing whatever was there.
    pub fn map(&mut self, addr: u64, len: u64, prot: Prot, kind: MapKind) -> SysResult<()> {
        let end = check(addr, len)?;
        self.unmap(addr, len)?;
        let (mut shared, mut file) = (None, None);
        match kind {
            MapKind::Private => {}
            MapKind::Shared => shared = Some((Shared::default(), addr)),
            MapKind::Object(o, at) => shared = Some((o, addr.wrapping_sub(at))),
            MapKind::File(f, at) => file = Some((f, addr.wrapping_sub(at))),
        }
        self.space.code_changed |= prot.allows(Prot::EXEC);
        self.space.areas.insert(addr, Area { end, prot, shared, file, dirty: false, keep: false });
        Ok(())
    }

    /// Remove mappings. Unmapped parts of the range are ignored.
    pub fn unmap(&mut self, addr: u64, len: u64) -> SysResult<()> {
        let end = check(addr, len)?;
        self.space.split(addr);
        self.space.split(end);
        let starts: Vec<u64> = self.space.areas.range(addr..end).map(|(s, _)| *s).collect();
        for start in starts {
            if let Some(a) = self.space.areas.remove(&start) {
                self.space.code_changed |= a.prot.allows(Prot::EXEC);
                self.pool_release_shared(a);
            }
        }
        self.drop_pages(addr, end);
        self.space.flush();
        Ok(())
    }

    fn pool_release_shared(&mut self, a: Area) {
        if let Some((obj, _)) = a.shared {
            // The last mapping of the object frees its pages.
            if let Ok(pages) = Rc::try_unwrap(obj) {
                pages.into_inner().into_values().for_each(|f| self.pool.release(f));
            }
        }
    }

    fn drop_pages(&mut self, addr: u64, end: u64) {
        let (first, last) = (addr / PAGE, end / PAGE);
        let pages = &mut self.space.pages;
        // Walk whichever is smaller: the range or the resident pages.
        let gone: Vec<u64> = if last - first < pages.len() as u64 {
            (first..last).filter(|p| pages.contains_key(p)).collect()
        } else {
            pages.keys().copied().filter(|p| (first..last).contains(p)).collect()
        };
        for p in gone {
            if let Some(f) = pages.remove(&p) {
                self.pool.release(f);
            }
        }
    }

    /// `MADV_DONTNEED`: forget the contents; the memory reads as zero again.
    pub fn discard(&mut self, addr: u64, len: u64) -> SysResult<()> {
        let end = check(addr, len)?;
        if !self.space.is_mapped(addr, end) {
            return Err(Errno::Nomem);
        }
        self.space.split(addr);
        self.space.split(end);
        if self.space.areas.range(addr..end).any(|(_, a)| a.dirty || a.shared.is_some()) {
            return Err(Errno::Inval);
        }
        self.drop_pages(addr, end);
        self.space.flush();
        Ok(())
    }

    /// Say that a mapping holds data that is nowhere else.
    pub fn set_dirty(&mut self, addr: u64) {
        if let Some(a) = self.space.areas.get_mut(&addr) {
            a.dirty = true;
        }
    }

    /// `MADV_DONTFORK` and `MADV_DOFORK`.
    pub fn keep_from_children(&mut self, addr: u64, len: u64, keep: bool) -> SysResult<()> {
        let end = check(addr, len)?;
        if !self.space.is_mapped(addr, end) {
            return Err(Errno::Nomem);
        }
        self.space.split(addr);
        self.space.split(end);
        self.space.areas.range_mut(addr..end).for_each(|(_, a)| a.keep = keep);
        Ok(())
    }

    /// Move or resize a mapping: `mremap`. `to` is a free range.
    pub fn remap(&mut self, addr: u64, len: u64, to: u64, new_len: u64) -> SysResult<()> {
        let end = check(addr, len)?;
        let new_end = check(to, new_len)?;
        if self.space.area(addr).is_none_or(|a| a.end < end) {
            return Err(Errno::Fault);
        }
        if new_len < len {
            self.unmap(addr + new_len, len - new_len)?;
        }
        let kept = addr + len.min(new_len);
        self.space.split(addr);
        self.space.split(kept);
        let Some(mut a) = self.space.areas.remove(&addr) else { return Err(Errno::Fault) };
        let delta = to.wrapping_sub(addr);
        a.end = new_end;
        if let Some((_, start)) = &mut a.shared {
            *start = start.wrapping_add(delta);
        }
        if let Some((_, start)) = &mut a.file {
            *start = start.wrapping_add(delta);
        }
        self.space.code_changed |= a.prot.allows(Prot::EXEC);
        self.space.areas.insert(to, a);
        if delta != 0 {
            let old: Vec<u64> = (addr / PAGE..kept / PAGE).filter(|p| self.space.pages.contains_key(p)).collect();
            for p in old {
                if let Some(f) = self.space.pages.remove(&p) {
                    self.space.pages.insert((p * PAGE).wrapping_add(delta) / PAGE, f);
                }
            }
            self.space.flush();
        }
        Ok(())
    }

    /// Provide a page of a file that was absent.
    pub fn fill(&mut self, addr: u64, key: PageKey, read: impl FnOnce(&mut [u8])) -> SysResult<()> {
        let f = self.pool.cached(key, read);
        self.fill_with(addr, f)
    }
    /// The same for a page past the end of the file.
    pub fn fill_zero(&mut self, addr: u64) -> SysResult<()> {
        let f = self.pool.alloc();
        self.fill_with(addr, f)
    }
    fn fill_with(&mut self, addr: u64, f: Option<u32>) -> SysResult<()> {
        self.space.out_of_memory |= f.is_none();
        if let Some(old) = self.space.pages.insert(addr / PAGE, f.ok_or(Errno::Nomem)?) {
            self.pool.release(old);
        }
        Ok(())
    }

    /// Change access rights. The whole range must be mapped.
    pub fn protect(&mut self, addr: u64, len: u64, prot: Prot) -> SysResult<()> {
        let end = check(addr, len)?;
        let s = &mut *self.space;
        if !s.is_mapped(addr, end) {
            return Err(Errno::Nomem);
        }
        s.split(addr);
        s.split(end);
        for (_, a) in s.areas.range_mut(addr..end) {
            a.dirty |= a.file.is_some() && prot.allows(Prot::WRITE);
            s.code_changed |= a.prot.allows(Prot::EXEC) || prot.allows(Prot::EXEC);
            a.prot = prot;
        }
        s.flush();
        Ok(())
    }

    /// A copy for `fork`: private pages are shared until one side writes.
    pub fn fork(&mut self) -> AddressSpace {
        let mut child = AddressSpace { areas: self.space.areas.clone(), pages: self.space.pages.clone(), ..Default::default() };
        for f in child.pages.values() {
            self.pool.uses[*f as usize] += 1;
        }
        let kept: Vec<(u64, u64)> = child.areas.iter().filter(|(_, a)| a.keep).map(|(s, a)| (*s, a.end - s)).collect();
        let mut mem = Memory { space: &mut child, pool: self.pool };
        for (at, len) in kept {
            let _ = mem.unmap(at, len); // cannot fail: it is one of its own areas
        }
        // Our own writes must now go through the copy check again.
        self.space.write.tag.fill(0);
        child
    }

    /// Free everything.
    pub fn clear(&mut self) {
        for (_, a) in std::mem::take(&mut self.space.areas) {
            self.pool_release_shared(a);
        }
        std::mem::take(&mut self.space.pages).into_values().for_each(|f| self.pool.release(f));
        self.space.flush();
    }

    /// Find the frame for an access, allocating or copying as needed.
    #[cold]
    fn translate(&mut self, addr: u64, access: Access) -> Result<usize, Fault> {
        let fault = Fault { addr, access };
        let need = match access {
            Access::Read => Prot::READ,
            Access::Write => Prot::WRITE,
            Access::Execute => Prot::EXEC,
        };
        if !self.space.area(addr).is_some_and(|a| a.prot.allows(need)) {
            return Err(fault);
        }
        let frame = self.frame_for(addr, access == Access::Write).ok_or(fault)?;
        let page = addr / PAGE;
        let tlb = match access {
            Access::Read => &mut self.space.read,
            Access::Write => &mut self.space.write,
            Access::Execute => &mut self.space.exec,
        };
        let slot = page as usize % TLB;
        tlb.tag[slot] = page + 1;
        tlb.frame[slot] = frame;
        Ok(frame as usize)
    }

    /// The frame behind a mapped address. `None` means out of memory.
    fn frame_for(&mut self, addr: u64, write: bool) -> Option<u32> {
        let page = addr / PAGE;
        let s = &mut *self.space;
        let found = if let Some((obj, origin)) = s.area(addr).and_then(|a| a.shared.as_ref()) {
            let index = addr.wrapping_sub(*origin) / PAGE;
            let mut pages = obj.borrow_mut();
            pages.get(&index).copied().or_else(|| {
                let f = self.pool.alloc()?;
                pages.insert(index, f);
                Some(f)
            })
        } else {
            match s.pages.get(&page).copied() {
                Some(f) if write && self.pool.uses[f as usize] > 1 => self.pool.alloc().inspect(|&copy| {
                    let data = *self.pool.frames[f as usize];
                    *self.pool.frames[copy as usize] = data;
                    self.pool.release(f);
                    s.pages.insert(page, copy);
                    s.read.forget(page);
                    s.exec.forget(page);
                }),
                Some(f) => Some(f),
                None if s.area(addr).is_some_and(|a| a.file.is_some()) => {
                    s.absent = Some(addr);
                    return None;
                }
                None => self.pool.alloc().inspect(|f| {
                    s.pages.insert(page, *f);
                }),
            }
        };
        self.space.out_of_memory |= found.is_none();
        found
    }

    #[inline(always)]
    fn read_frame(&mut self, addr: u64) -> Result<usize, Fault> {
        match self.space.read.find(addr / PAGE) {
            Some(f) => Ok(f),
            None => self.translate(addr, Access::Read),
        }
    }
    #[inline(always)]
    fn write_frame(&mut self, addr: u64) -> Result<usize, Fault> {
        match self.space.write.find(addr / PAGE) {
            Some(f) => Ok(f),
            None => self.translate(addr, Access::Write),
        }
    }

    // ---- access from the kernel ----

    pub fn read_bytes(&mut self, addr: u64, len: usize) -> SysResult<Vec<u8>> {
        // Check before allocating: `len` comes from the program.
        if len as u64 > self.pool.max as u64 * PAGE {
            return Err(Errno::Fault);
        }
        let mut out = vec![0; len];
        for (a, at, n) in pieces(addr, len) {
            let f = self.read_frame(a).map_err(|_| Errno::Fault)?;
            let o = (a & OFFSET) as usize;
            out[at..at + n].copy_from_slice(&self.pool.frames[f][o..o + n]);
        }
        Ok(out)
    }

    pub fn write_bytes(&mut self, addr: u64, data: &[u8]) -> SysResult<()> {
        for (a, at, n) in pieces(addr, data.len()) {
            let f = self.write_frame(a).map_err(|_| Errno::Fault)?;
            let o = (a & OFFSET) as usize;
            self.pool.frames[f][o..o + n].copy_from_slice(&data[at..at + n]);
        }
        Ok(())
    }

    /// Whether the kernel may write here, without changing anything.
    pub fn can_write(&mut self, addr: u64, len: usize) -> bool {
        pieces(addr, len).all(|(a, _, _)| self.write_frame(a).is_ok())
    }

    /// Fill mapped memory regardless of its access rights, as the loader does.
    pub fn initialize(&mut self, addr: u64, data: &[u8]) -> SysResult<()> {
        for (a, at, n) in pieces(addr, data.len()) {
            if self.space.area(a).is_none() {
                return Err(Errno::Fault);
            }
            let f = self.frame_for(a, true).ok_or(Errno::Nomem)? as usize;
            let o = (a & OFFSET) as usize;
            self.pool.frames[f][o..o + n].copy_from_slice(&data[at..at + n]);
        }
        Ok(())
    }

    /// Read a NUL-terminated string of at most `max` bytes.
    pub fn read_cstr(&mut self, addr: u64, max: usize) -> SysResult<Vec<u8>> {
        let mut out = Vec::new();
        for (a, _, n) in pieces(addr, max) {
            let f = self.read_frame(a).map_err(|_| Errno::Fault)?;
            let o = (a & OFFSET) as usize;
            let part = &self.pool.frames[f][o..o + n];
            if let Some(end) = part.iter().position(|b| *b == 0) {
                out.extend_from_slice(&part[..end]);
                return Ok(out);
            }
            out.extend_from_slice(part);
        }
        Err(Errno::Nametoolong)
    }

    pub fn read_u64(&mut self, addr: u64) -> SysResult<u64> {
        self.load(addr).map(u64::from_le_bytes).map_err(|_| Errno::Fault)
    }
    pub fn read_u32(&mut self, addr: u64) -> SysResult<u32> {
        self.load(addr).map(u32::from_le_bytes).map_err(|_| Errno::Fault)
    }
    pub fn write_u32(&mut self, addr: u64, v: u32) -> SysResult<()> {
        self.write_bytes(addr, &v.to_le_bytes())
    }
}

impl Mem for Memory<'_> {
    #[inline]
    fn load<const N: usize>(&mut self, addr: u64) -> Result<[u8; N], Fault> {
        let o = (addr & OFFSET) as usize;
        if o + N <= PAGE as usize {
            let f = self.read_frame(addr)?;
            return Ok(self.pool.frames[f][o..o + N].try_into().unwrap());
        }
        let mut out = [0; N];
        for (a, at, n) in pieces(addr, N) {
            let (f, o) = (self.read_frame(a)?, (a & OFFSET) as usize);
            out[at..at + n].copy_from_slice(&self.pool.frames[f][o..o + n]);
        }
        Ok(out)
    }

    #[inline]
    fn store<const N: usize>(&mut self, addr: u64, v: [u8; N]) -> Result<(), Fault> {
        let o = (addr & OFFSET) as usize;
        if o + N <= PAGE as usize {
            let f = self.write_frame(addr)?;
            self.pool.frames[f][o..o + N].copy_from_slice(&v);
            return Ok(());
        }
        // Check every page before writing any byte.
        for (a, _, _) in pieces(addr, N) {
            self.write_frame(a)?;
        }
        for (a, at, n) in pieces(addr, N) {
            let (f, o) = (self.write_frame(a)?, (a & OFFSET) as usize);
            self.pool.frames[f][o..o + n].copy_from_slice(&v[at..at + n]);
        }
        Ok(())
    }

    // One thread runs at a time until M3, so a plain compare and store is atomic.
    fn cas<const N: usize>(&mut self, addr: u64, old: [u8; N], new: [u8; N]) -> Result<bool, Fault> {
        self.write_frame(addr)?;
        let same = self.load::<N>(addr)? == old;
        if same {
            self.store(addr, new)?;
        }
        Ok(same)
    }

    #[inline]
    fn fetch(&mut self, addr: u64) -> Result<u32, Fault> {
        let f = match self.space.exec.find(addr / PAGE) {
            Some(f) => f,
            None => self.translate(addr, Access::Execute)?,
        };
        let o = (addr & OFFSET) as usize;
        Ok(u32::from_le_bytes(self.pool.frames[f][o..o + 4].try_into().unwrap()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Memory with a 1 MiB limit. Leaked, as tests are short.
    fn space() -> Memory<'static> {
        let (space, pool) = (Box::default(), Box::new(FramePool::new(1 << 20)));
        Memory { space: Box::leak(space), pool: Box::leak(pool) }
    }

    #[test]
    fn protects_and_splits() {
        let mut m = space();
        m.map(0x10000, 0x4000, Prot::RW, MapKind::Private).unwrap();
        m.store(0x11ffc, [1u8, 2, 3, 4, 5, 6, 7, 8]).unwrap(); // crosses a page
        assert_eq!(m.load::<8>(0x11ffc), Ok([1, 2, 3, 4, 5, 6, 7, 8]));

        m.protect(0x12000, 0x1000, Prot::READ).unwrap();
        let denied = Fault { addr: 0x12000, access: Access::Write };
        assert_eq!(m.store(0x11ffc, [9u8; 8]), Err(denied));
        assert_eq!(m.load::<4>(0x11ffc), Ok([1, 2, 3, 4]), "a failed store writes nothing");
        assert_eq!(m.fetch(0x12000), Err(Fault { addr: 0x12000, access: Access::Execute }));

        m.unmap(0x11000, 0x1000).unwrap();
        assert!(m.load::<1>(0x11fff).is_err());
        assert_eq!(m.load::<4>(0x12000), Ok([5, 6, 7, 8]), "neighbours survive");
        assert_eq!(m.protect(0x10000, 0x4000, Prot::RW), Err(Errno::Nomem), "range has a hole");
    }

    #[test]
    fn remapping_gives_zeroed_memory() {
        let mut m = space();
        m.map(0x10000, 0x1000, Prot::RW, MapKind::Private).unwrap();
        m.store(0x10000, [7u8; 8]).unwrap();
        m.map(0x10000, 0x1000, Prot::RW, MapKind::Private).unwrap();
        assert_eq!(m.load::<8>(0x10000), Ok([0; 8]));
    }

    #[test]
    fn reservations_are_free_and_the_limit_holds() {
        let mut m = space();
        m.map(0x10_0000_0000, 1 << 36, Prot::RW, MapKind::Private).unwrap();
        assert_eq!(m.pool.used(), 0);
        let mut touched = 0;
        while m.store(0x10_0000_0000 + touched * PAGE, [1u8]).is_ok() {
            touched += 1;
        }
        assert_eq!(touched, 256, "1 MiB limit");
        assert!(m.space.out_of_memory());
    }

    #[test]
    fn finds_the_highest_gap() {
        let mut m = space();
        let top = 0x100_0000;
        assert_eq!(m.space.find_free(0x2000, top), Some(top - 0x2000));
        m.map(top - 0x1000, 0x1000, Prot::READ, MapKind::Private).unwrap();
        m.map(top - 0x4000, 0x1000, Prot::READ, MapKind::Private).unwrap();
        assert_eq!(m.space.find_free(0x2000, top), Some(top - 0x3000));
        assert_eq!(m.space.find_free(0x3000, top), Some(top - 0x7000));
        assert!(!m.space.is_free(top - 0x2000, 0x2000));
        assert!(m.space.is_free(top - 0x3000, 0x2000));
    }

    fn file() -> (Rc<MappedFile>, Rc<RefCell<Vec<Ino>>>) {
        let closing: Rc<RefCell<Vec<Ino>>> = Rc::default();
        (Rc::new(MappedFile { ino: 7, closing: closing.clone() }), closing)
    }

    #[test]
    fn file_pages_are_read_once_and_shared() {
        let mut m = space();
        let (f, closing) = file();
        m.map(0x10000, 0x3000, Prot::READ, MapKind::File(f.clone(), 0x5000)).unwrap();
        m.map(0x20000, 0x1000, Prot::RW, MapKind::File(f, 0x6000)).unwrap();
        assert!(m.load::<1>(0x11010).is_err());
        assert_eq!(m.space.absent, Some(0x11010));
        assert!(!m.space.out_of_memory());
        assert_eq!(m.space.file_at(0x11010), Some((7, 0x6000)));
        assert_eq!(m.space.absent_pages(0x11000, 0x20000), [0x11000, 0x12000]);
        m.fill(0x11010, ([1; 32], 6), |b| b.fill(3)).unwrap();
        m.fill(0x20000, ([1; 32], 6), |_| panic!("it is cached")).unwrap();
        assert_eq!(m.load::<1>(0x11010), Ok([3]));
        m.store(0x20010, [9u8]).unwrap();
        assert_eq!(m.load::<1>(0x11010), Ok([3]), "a private write is not seen elsewhere");
        m.discard(0x11000, 0x1000).unwrap();
        assert!(m.load::<1>(0x11010).is_err(), "it is read from the file again");
        m.clear();
        assert_eq!(*closing.borrow(), [7], "closed once, after its last mapping");
        assert_eq!((m.pool.used(), m.pool.cache.len()), (0, 1), "the page stays cached");
        m.pool.drop_unused();
        assert_eq!((m.pool.free.len(), m.pool.cache.len()), (m.pool.frames.len(), 0));
    }

    #[test]
    fn remapping_moves_pages() {
        let mut m = space();
        let object = Shared::default();
        m.map(0x10000, 0x3000, Prot::RW, MapKind::Private).unwrap();
        m.map(0x30000, 0x1000, Prot::RW, MapKind::Object(object.clone(), 0x2000)).unwrap();
        m.store(0x11000, [5u8]).unwrap();
        m.store(0x30000, [6u8]).unwrap();
        assert!(object.borrow().contains_key(&2));
        m.remap(0x10000, 0x3000, 0x50000, 0x5000).unwrap();
        assert_eq!(m.load::<1>(0x51000), Ok([5]));
        assert_eq!(m.load::<1>(0x54000), Ok([0]));
        assert!(m.load::<1>(0x11000).is_err());
        m.remap(0x50000, 0x5000, 0x20000, 0x5000).unwrap();
        assert_eq!(m.load::<1>(0x21000), Ok([5]), "also to a lower address");
        m.remap(0x20000, 0x5000, 0x50000, 0x5000).unwrap();
        m.remap(0x50000, 0x5000, 0x50000, 0x1000).unwrap();
        assert!(m.load::<1>(0x51000).is_err());
        m.remap(0x30000, 0x1000, 0x70000, 0x1000).unwrap();
        assert_eq!(m.load::<1>(0x70000), Ok([6]));
        assert_eq!(m.remap(0x50000, 0x2000, 0x90000, 0x2000), Err(Errno::Fault));
    }

    #[test]
    fn some_memory_stays_with_the_parent() {
        let mut m = space();
        m.map(0x10000, 0x2000, Prot::RW, MapKind::Private).unwrap();
        m.store(0x10000, [1u8]).unwrap();
        m.store(0x11000, [1u8]).unwrap();
        m.keep_from_children(0x11000, 0x1000, true).unwrap();
        let mut child = m.fork();
        assert_eq!(m.load::<1>(0x11000), Ok([1]));
        let mut c = Memory { space: &mut child, pool: m.pool };
        assert_eq!(c.load::<1>(0x10000), Ok([1]));
        assert!(c.load::<1>(0x11000).is_err());
    }

    #[test]
    fn fork_copies_only_what_changes() {
        let mut m = space();
        m.map(0x10000, 0x2000, Prot::RW, MapKind::Private).unwrap();
        m.map(0x20000, 0x1000, Prot::RW, MapKind::Shared).unwrap();
        m.store(0x10000, [1u8]).unwrap();
        m.store(0x11000, [2u8]).unwrap();
        let before = m.pool.used();
        let mut child = m.fork();
        assert_eq!(m.pool.used(), before, "nothing is copied yet");

        m.store(0x10000, [9u8]).unwrap();
        m.store(0x20000, [5u8]).unwrap(); // first touched after the fork
        let mut c = Memory { space: &mut child, pool: m.pool };
        assert_eq!(c.load::<1>(0x10000), Ok([1]), "the parent's write is private");
        assert_eq!(c.load::<1>(0x20000), Ok([5]), "shared memory stays shared");
        assert_eq!(c.space.word_key(0x20004), m.space.word_key(0x20004));
        c.store(0x11000, [7u8]).unwrap();
        assert_eq!(c.load::<1>(0x11000), Ok([7]), "a stale read translation would give 2");
        c.clear();
        let mut m = Memory { space: m.space, pool: c.pool };
        assert_eq!(m.load::<1>(0x11000), Ok([2]));
        m.clear();
        assert_eq!(m.pool.used(), 0, "every frame is released exactly once");
    }
}
