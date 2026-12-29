//! ELF64 AArch64 program files.

use crate::errno::{Errno, SysResult};
use crate::mm::{page_up, MapKind, MappedFile, Memory, Prot, PAGE};
use std::rc::Rc;

/// Where position-independent programs are loaded.
pub const PIE_BASE: u64 = 0xaaaa_0000_0000;
/// Where the dynamic loader is placed.
pub const INTERP_BASE: u64 = 0xbbbb_0000_0000;

/// A program placed in memory.
#[derive(Debug, PartialEq, Eq)]
pub struct Loaded {
    pub entry: u64,
    /// Address and count of the program headers, for the auxiliary vector.
    pub phdr: u64,
    pub phnum: u64,
    /// First page after the program: the start of the heap.
    pub end: u64,
    /// The dynamic loader the program asks for.
    pub interp: Option<String>,
}

/// Why a file cannot be loaded.
#[derive(Debug, PartialEq, Eq)]
pub enum LoadError {
    NotElf,
    /// Not a 64-bit little-endian ARM64 program.
    WrongMachine,
    Malformed(&'static str),
    Memory(Errno),
    /// Its contents are not loaded yet: see `System::take_wanted`.
    NotLoaded,
}
impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            LoadError::NotElf => write!(f, "not an ELF program"),
            LoadError::WrongMachine => write!(f, "not an ARM64 Linux program"),
            LoadError::Malformed(m) => write!(f, "damaged ELF file: {m}"),
            LoadError::Memory(e) => write!(f, "cannot map the program: {e:?}"),
            LoadError::NotLoaded => write!(f, "the program is not loaded yet"),
        }
    }
}

struct Header {
    kind: u32,
    flags: u32,
    offset: u64,
    vaddr: u64,
    filesz: u64,
    memsz: u64,
}

fn num<const N: usize>(b: &[u8], at: u64) -> Option<u64> {
    let at = usize::try_from(at).ok()?;
    let mut v = [0; 8];
    v[..N].copy_from_slice(b.get(at..at.checked_add(N)?)?);
    Some(u64::from_le_bytes(v))
}

fn slice(b: &[u8], at: u64, len: u64) -> Option<&[u8]> {
    b.get(usize::try_from(at).ok()?..usize::try_from(at.checked_add(len)?).ok()?)
}

const PT_LOAD: u32 = 1;
const PT_INTERP: u32 = 3;
const PHENT: u64 = 56;

/// Reads part of a file: position and length. Gives less at the end of the file.
pub type Read<'a> = dyn FnMut(u64, u64) -> Result<Vec<u8>, LoadError> + 'a;

/// Load a program file. Position-independent files go at `pie_base`. Parts that
/// are not writable stay in `mapped`, if given, and are read when first used.
pub fn load(
    read: &mut Read,
    mapped: Option<&Rc<MappedFile>>,
    mem: &mut Memory,
    pie_base: u64,
) -> Result<Loaded, LoadError> {
    let bad = LoadError::Malformed;
    let head = read(0, 64)?;
    let file = &head[..];
    if file.get(..4) != Some(b"\x7fELF") {
        return Err(LoadError::NotElf);
    }
    if file.get(4..6) != Some(&[2, 1]) || num::<2>(file, 18) != Some(183) {
        return Err(LoadError::WrongMachine);
    }
    let field = |at| num::<8>(file, at).ok_or(bad("header"));
    let base = match num::<2>(file, 16) {
        Some(2) => 0,
        Some(3) => pie_base,
        _ => return Err(bad("not an executable")),
    };
    let (entry, phoff) = (field(24)?, field(32)?);
    if num::<2>(file, 54) != Some(PHENT) {
        return Err(bad("program header size"));
    }
    let phnum = num::<2>(file, 56).ok_or(bad("header"))?;

    let table = read(phoff, phnum * PHENT)?;
    let mut headers = Vec::new();
    for i in 0..phnum {
        let h = slice(&table, i * PHENT, PHENT).ok_or(bad("program headers"))?;
        let q = |o| num::<8>(h, o).unwrap_or(0);
        headers.push(Header {
            kind: q(0) as u32,
            flags: (q(0) >> 32) as u32,
            offset: q(8),
            vaddr: q(16),
            filesz: q(32),
            memsz: q(40),
        });
    }
    let interp = match headers.iter().find(|h| h.kind == PT_INTERP) {
        Some(h) => {
            let p = read(h.offset, h.filesz.min(4096))?;
            Some(String::from_utf8_lossy(&p).trim_end_matches('\0').to_string())
        }
        None => None,
    };

    let (mut end, mut phdr) = (0, 0);
    for h in headers.iter().filter(|h| h.kind == PT_LOAD && h.memsz != 0) {
        if h.filesz > h.memsz {
            return Err(bad("segment sizes"));
        }
        let at = base.checked_add(h.vaddr).ok_or(bad("segment address"))?;
        let first = at & !(PAGE - 1);
        let last = at.checked_add(h.memsz).and_then(page_up).ok_or(bad("segment address"))?;
        // ELF flags are X=1 W=2 R=4; PROT bits are the reverse.
        let prot = Prot(((h.flags >> 2 & 1) | (h.flags & 2) | (h.flags & 1) << 2) as u8);
        if !mem.space.is_free(first, last - first) {
            return Err(bad("segments overlap"));
        }
        let lazy = !prot.allows(Prot::WRITE) && h.filesz == h.memsz && h.offset % PAGE == at % PAGE;
        match mapped {
            Some(f) if lazy => {
                let kind = MapKind::File(f.clone(), h.offset & !(PAGE - 1));
                mem.map(first, last - first, prot, kind).map_err(LoadError::Memory)?;
            }
            _ => {
                let data = read(h.offset, h.filesz)?;
                if data.len() as u64 != h.filesz {
                    return Err(bad("segment outside the file"));
                }
                let put = |mem: &mut Memory| -> SysResult<()> {
                    mem.map(first, last - first, prot, MapKind::Private)?;
                    mem.set_dirty(first);
                    mem.initialize(at, &data)
                };
                put(mem).map_err(LoadError::Memory)?;
            }
        }
        end = end.max(last);
        if (h.offset..h.offset.saturating_add(h.filesz)).contains(&phoff) {
            phdr = at + (phoff - h.offset);
        }
    }
    if end == 0 {
        return Err(bad("nothing to load"));
    }
    Ok(Loaded { entry: base.wrapping_add(entry), phdr, phnum, end, interp })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::mm::{AddressSpace, FramePool};

    /// Build a one-segment program from instruction words.
    pub(crate) fn program(code: &[u32]) -> Vec<u8> {
        let mut f = b"\x7fELF\x02\x01\x01".to_vec();
        f.resize(16, 0);
        let len = 64 + 56 + code.len() as u64 * 4;
        let mut put = |v: u64, n: usize| f.extend_from_slice(&v.to_le_bytes()[..n]);
        for (v, n) in [(2, 2), (183, 2), (1, 4), (0x40_0078, 8), (64, 8), (0, 8), (0, 4)] {
            put(v, n);
        }
        for (v, n) in [(64, 2), (56, 2), (1, 2), (0, 2), (0, 2), (0, 2)] {
            put(v, n);
        }
        for (v, n) in [(1, 4), (5, 4), (0, 8), (0x40_0000, 8), (0x40_0000, 8), (len, 8), (len + 0x2000, 8), (4096, 8)] {
            put(v, n);
        }
        code.iter().for_each(|i| f.extend_from_slice(&i.to_le_bytes()));
        f
    }

    fn load(file: &[u8], mem: &mut Memory, base: u64) -> Result<Loaded, LoadError> {
        let mut read = |at: u64, len: u64| {
            let from = file.len().min(at as usize);
            Ok(file[from..file.len().min(at.saturating_add(len) as usize)].to_vec())
        };
        super::load(&mut read, None, mem, base)
    }

    fn try_load(file: &[u8]) -> Result<Loaded, LoadError> {
        let (mut space, mut pool) = (AddressSpace::default(), FramePool::new(1 << 20));
        load(file, &mut Memory { space: &mut space, pool: &mut pool }, PIE_BASE)
    }

    #[test]
    fn loads_a_static_program() {
        let (mut space, mut pool) = (AddressSpace::default(), FramePool::new(1 << 20));
        let mut m = Memory { space: &mut space, pool: &mut pool };
        let l = load(&program(&[0xd503_201f]), &mut m, PIE_BASE).unwrap();
        assert_eq!(l, Loaded { entry: 0x40_0078, phdr: 0x40_0040, phnum: 1, end: 0x40_3000, interp: None });
        assert_eq!(m.read_u64(l.entry).unwrap(), 0xd503_201f, "memory after the file data is zero");
    }

    #[test]
    fn rejects_bad_files() {
        assert_eq!(try_load(b"#!/bin/sh"), Err(LoadError::NotElf));
        let good = program(&[0]);
        let mut x86 = good.clone();
        x86[18] = 62;
        assert_eq!(try_load(&x86), Err(LoadError::WrongMachine));
        // Truncating or corrupting any header byte must never panic.
        for n in 0..good.len() {
            let _ = try_load(&good[..n]);
        }
        for at in 0..120 {
            let mut f = good.clone();
            f[at] ^= 0xff;
            let _ = try_load(&f);
        }
    }
}
