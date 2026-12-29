//! Guest memory: mappings, page tables and a software TLB. See `SPEC.md` §5.
//!
//! Pages are allocated on first touch, so large reservations cost nothing.
//! M3 moves the frames into the memory shared by all vCPU workers; the interface
//! stays.

use crate::errno::{Errno, SysResult};
use std::collections::{BTreeMap, HashMap};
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

#[derive(Debug, Clone, Copy)]
struct Area {
    end: u64,
    prot: Prot,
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

type Frame = Box<[u8; PAGE as usize]>;

/// The memory of one process.
pub struct AddressSpace {
    /// Mapped ranges by start address. They never overlap.
    areas: BTreeMap<u64, Area>,
    pages: HashMap<u64, u32>,
    frames: Vec<Frame>,
    free: Vec<u32>,
    read: Tlb,
    write: Tlb,
    exec: Tlb,
    max_frames: usize,
    code_changed: bool,
    out_of_memory: bool,
}

pub fn page_up(v: u64) -> Option<u64> {
    v.checked_add(OFFSET).map(|v| v & !OFFSET)
}

impl AddressSpace {
    /// An empty address space that may use at most `max_bytes` of real memory.
    pub fn new(max_bytes: u64) -> Self {
        AddressSpace {
            areas: BTreeMap::new(),
            pages: HashMap::new(),
            frames: Vec::new(),
            free: Vec::new(),
            read: Tlb::default(),
            write: Tlb::default(),
            exec: Tlb::default(),
            max_frames: (max_bytes / PAGE) as usize,
            code_changed: false,
            out_of_memory: false,
        }
    }

    /// Bytes of real memory in use.
    pub fn resident(&self) -> u64 {
        self.pages.len() as u64 * PAGE
    }

    /// Whether executable mappings changed since the last call.
    pub fn take_code_changed(&mut self) -> bool {
        std::mem::take(&mut self.code_changed)
    }

    /// Whether the last fault was caused by the memory limit.
    pub fn out_of_memory(&self) -> bool {
        self.out_of_memory
    }

    fn check(addr: u64, len: u64) -> SysResult<u64> {
        let end = addr.checked_add(len).ok_or(Errno::Nomem)?;
        if addr & OFFSET != 0 || len == 0 || len & OFFSET != 0 {
            return Err(Errno::Inval);
        }
        if end > TOP { Err(Errno::Nomem) } else { Ok(end) }
    }

    /// Make `addr` an area boundary, if it is inside an area.
    fn split(&mut self, addr: u64) {
        if let Some((_, a)) = self.areas.range_mut(..addr).next_back() {
            if a.end > addr {
                let tail = *a;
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

    /// Map zeroed memory, replacing whatever was there.
    pub fn map(&mut self, addr: u64, len: u64, prot: Prot) -> SysResult<()> {
        let end = Self::check(addr, len)?;
        self.unmap(addr, len)?;
        self.areas.insert(addr, Area { end, prot });
        Ok(())
    }

    /// Remove mappings. Unmapped parts of the range are ignored.
    pub fn unmap(&mut self, addr: u64, len: u64) -> SysResult<()> {
        let end = Self::check(addr, len)?;
        self.split(addr);
        self.split(end);
        let starts: Vec<u64> = self.areas.range(addr..end).map(|(s, _)| *s).collect();
        for s in starts {
            if let Some(a) = self.areas.remove(&s) {
                self.code_changed |= a.prot.allows(Prot::EXEC);
            }
        }
        let (first, last) = (addr / PAGE, end / PAGE);
        // Walk whichever is smaller: the range or the resident pages.
        let gone: Vec<u64> = if last - first < self.pages.len() as u64 {
            (first..last).filter(|p| self.pages.contains_key(p)).collect()
        } else {
            self.pages.keys().copied().filter(|p| (first..last).contains(p)).collect()
        };
        for p in gone {
            if let Some(f) = self.pages.remove(&p) {
                self.free.push(f);
            }
        }
        self.flush();
        Ok(())
    }

    /// Change access rights. The whole range must be mapped.
    pub fn protect(&mut self, addr: u64, len: u64, prot: Prot) -> SysResult<()> {
        let end = Self::check(addr, len)?;
        if !self.is_mapped(addr, end) {
            return Err(Errno::Nomem);
        }
        self.split(addr);
        self.split(end);
        for (_, a) in self.areas.range_mut(addr..end) {
            self.code_changed |= a.prot.allows(Prot::EXEC) || prot.allows(Prot::EXEC);
            a.prot = prot;
        }
        self.flush();
        Ok(())
    }

    fn is_mapped(&self, addr: u64, end: u64) -> bool {
        let mut at = addr;
        while at < end {
            match self.areas.range(..=at).next_back() {
                Some((_, a)) if a.end > at => at = a.end,
                _ => return false,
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

    /// Find the frame for an access, allocating it on first touch.
    #[cold]
    fn translate(&mut self, addr: u64, access: Access) -> Result<usize, Fault> {
        let fault = Fault { addr, access };
        let need = match access {
            Access::Read => Prot::READ,
            Access::Write => Prot::WRITE,
            Access::Execute => Prot::EXEC,
        };
        let area = self.areas.range(..=addr).next_back().map(|(_, a)| *a);
        if !area.is_some_and(|a| a.end > addr && a.prot.allows(need)) {
            return Err(fault);
        }
        let frame = self.frame_for(addr / PAGE).ok_or(fault)?;
        let page = addr / PAGE;
        let tlb = match access {
            Access::Read => &mut self.read,
            Access::Write => &mut self.write,
            Access::Execute => &mut self.exec,
        };
        let slot = page as usize % TLB;
        tlb.tag[slot] = page + 1;
        tlb.frame[slot] = frame;
        Ok(frame as usize)
    }

    fn frame_for(&mut self, page: u64) -> Option<u32> {
        if let Some(f) = self.pages.get(&page) {
            return Some(*f);
        }
        let f = match self.free.pop() {
            Some(f) => {
                self.frames[f as usize].fill(0);
                f
            }
            None if self.frames.len() < self.max_frames => {
                self.frames.push(Box::new([0; PAGE as usize]));
                self.frames.len() as u32 - 1
            }
            None => {
                self.out_of_memory = true;
                return None;
            }
        };
        self.pages.insert(page, f);
        Some(f)
    }

    #[inline(always)]
    fn read_frame(&mut self, addr: u64) -> Result<usize, Fault> {
        let page = addr / PAGE;
        let slot = page as usize % TLB;
        if self.read.tag[slot] == page + 1 {
            return Ok(self.read.frame[slot] as usize);
        }
        self.translate(addr, Access::Read)
    }
    #[inline(always)]
    fn write_frame(&mut self, addr: u64) -> Result<usize, Fault> {
        let page = addr / PAGE;
        let slot = page as usize % TLB;
        if self.write.tag[slot] == page + 1 {
            return Ok(self.write.frame[slot] as usize);
        }
        self.translate(addr, Access::Write)
    }

    // ---- access from the kernel ----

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

    pub fn read_bytes(&mut self, addr: u64, len: usize) -> SysResult<Vec<u8>> {
        // Check before allocating: `len` comes from the program.
        if len as u64 > self.max_frames as u64 * PAGE {
            return Err(Errno::Fault);
        }
        let mut out = vec![0; len];
        for (a, at, n) in Self::pieces(addr, len) {
            let f = self.read_frame(a).map_err(|_| Errno::Fault)?;
            let o = (a & OFFSET) as usize;
            out[at..at + n].copy_from_slice(&self.frames[f][o..o + n]);
        }
        Ok(out)
    }

    pub fn write_bytes(&mut self, addr: u64, data: &[u8]) -> SysResult<()> {
        for (a, at, n) in Self::pieces(addr, data.len()) {
            let f = self.write_frame(a).map_err(|_| Errno::Fault)?;
            let o = (a & OFFSET) as usize;
            self.frames[f][o..o + n].copy_from_slice(&data[at..at + n]);
        }
        Ok(())
    }

    /// Fill mapped memory regardless of its access rights, as the loader does.
    pub fn initialize(&mut self, addr: u64, data: &[u8]) -> SysResult<()> {
        for (a, at, n) in Self::pieces(addr, data.len()) {
            if !self.is_mapped(a, a + 1) {
                return Err(Errno::Fault);
            }
            let f = self.frame_for(a / PAGE).ok_or(Errno::Nomem)? as usize;
            let o = (a & OFFSET) as usize;
            self.frames[f][o..o + n].copy_from_slice(&data[at..at + n]);
        }
        Ok(())
    }

    /// Read a NUL-terminated string of at most `max` bytes.
    pub fn read_cstr(&mut self, addr: u64, max: usize) -> SysResult<Vec<u8>> {
        let mut out = Vec::new();
        for (a, _, n) in Self::pieces(addr, max) {
            let f = self.read_frame(a).map_err(|_| Errno::Fault)?;
            let o = (a & OFFSET) as usize;
            let part = &self.frames[f][o..o + n];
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
}

impl Mem for AddressSpace {
    #[inline]
    fn load<const N: usize>(&mut self, addr: u64) -> Result<[u8; N], Fault> {
        let o = (addr & OFFSET) as usize;
        if o + N <= PAGE as usize {
            let f = self.read_frame(addr)?;
            return Ok(self.frames[f][o..o + N].try_into().unwrap());
        }
        let mut out = [0; N];
        for (a, at, n) in Self::pieces(addr, N) {
            let (f, o) = (self.read_frame(a)?, (a & OFFSET) as usize);
            out[at..at + n].copy_from_slice(&self.frames[f][o..o + n]);
        }
        Ok(out)
    }

    #[inline]
    fn store<const N: usize>(&mut self, addr: u64, v: [u8; N]) -> Result<(), Fault> {
        let o = (addr & OFFSET) as usize;
        if o + N <= PAGE as usize {
            let f = self.write_frame(addr)?;
            self.frames[f][o..o + N].copy_from_slice(&v);
            return Ok(());
        }
        // Check every page before writing any byte.
        for (a, _, _) in Self::pieces(addr, N) {
            self.write_frame(a)?;
        }
        for (a, at, n) in Self::pieces(addr, N) {
            let (f, o) = (self.write_frame(a)?, (a & OFFSET) as usize);
            self.frames[f][o..o + n].copy_from_slice(&v[at..at + n]);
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
        let page = addr / PAGE;
        let slot = page as usize % TLB;
        let f = if self.exec.tag[slot] == page + 1 {
            self.exec.frame[slot] as usize
        } else {
            self.translate(addr, Access::Execute)?
        };
        let o = (addr & OFFSET) as usize;
        Ok(u32::from_le_bytes(self.frames[f][o..o + 4].try_into().unwrap()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn space() -> AddressSpace {
        AddressSpace::new(1 << 20)
    }

    #[test]
    fn protects_and_splits() {
        let mut m = space();
        m.map(0x10000, 0x4000, Prot::RW).unwrap();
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
        m.map(0x10000, 0x1000, Prot::RW).unwrap();
        m.store(0x10000, [7u8; 8]).unwrap();
        m.map(0x10000, 0x1000, Prot::RW).unwrap();
        assert_eq!(m.load::<8>(0x10000), Ok([0; 8]));
    }

    #[test]
    fn reservations_are_free_and_the_limit_holds() {
        let mut m = space();
        m.map(0x10_0000_0000, 1 << 36, Prot::RW).unwrap();
        assert_eq!(m.resident(), 0);
        let mut touched = 0;
        while m.store(0x10_0000_0000 + touched * PAGE, [1u8]).is_ok() {
            touched += 1;
        }
        assert_eq!(touched, 256, "1 MiB limit");
        assert!(m.out_of_memory());
    }

    #[test]
    fn finds_the_highest_gap() {
        let mut m = space();
        let top = 0x100_0000;
        assert_eq!(m.find_free(0x2000, top), Some(top - 0x2000));
        m.map(top - 0x1000, 0x1000, Prot::READ).unwrap();
        m.map(top - 0x4000, 0x1000, Prot::READ).unwrap();
        assert_eq!(m.find_free(0x2000, top), Some(top - 0x3000));
        assert_eq!(m.find_free(0x3000, top), Some(top - 0x7000));
        assert!(!m.is_free(top - 0x2000, 0x2000));
        assert!(m.is_free(top - 0x3000, 0x2000));
    }
}
