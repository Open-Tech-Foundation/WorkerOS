//! Files in memory: pages read when first touched, and mappings that programs
//! share with each other and with the file.
//!
//! `MAP_SHARED` pages live outside the file system while mapped. Reading the file
//! first writes changed pages back, and writing it updates them, so both views
//! always agree.

use crate::errno::{Errno, SysResult};
use crate::mm::{MappedFile, Shared, PAGE};
use crate::system::System;
use crate::vfs::{Ino, Vfs};
use std::rc::Rc;

pub(crate) struct SharedFile {
    pages: Shared,
    /// Keeps the file open until the pages are written back.
    _file: Rc<MappedFile>,
}

impl System {
    /// Keep a file open for as long as the result is used.
    pub(crate) fn keep_open(&mut self, ino: Ino) -> SysResult<Rc<MappedFile>> {
        self.vfs.hold(ino)?;
        Ok(Rc::new(MappedFile { ino, closing: self.closing.clone() }))
    }

    /// Provide a file page that a program touched. Returns false if its contents
    /// must be loaded first.
    pub(crate) fn fill(&mut self, pid: u32, addr: u64) -> SysResult<bool> {
        let space = self.procs.get(&pid).map(|p| p.space).ok_or(Errno::Srch)?;
        let space = &mut self.spaces.get_mut(&space).ok_or(Errno::Fault)?.mem;
        let (ino, at) = space.file_at(addr).ok_or(Errno::Fault)?;
        let mut mem = crate::mm::Memory { space, pool: &mut self.pool };
        match self.vfs.chunk_at(ino, at) {
            None => mem.fill_zero(addr)?,
            Some((name, Some(data))) => {
                let from = (at % crate::vfs::CHUNK_SIZE as u64) as usize;
                mem.fill(addr, (name, from as u32 / PAGE as u32), |page| {
                    let part = &data[from.min(data.len())..data.len().min(from + PAGE as usize)];
                    page[..part.len()].copy_from_slice(part);
                })?;
            }
            Some((_, None)) => {
                let missing = self.vfs.missing_for_read(ino, at, 1);
                self.want(missing)?;
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The pages of a file that all its shared mappings use, with `len` bytes from
    /// `at` ready. The contents must be loaded.
    pub(crate) fn share_file(&mut self, ino: Ino, at: u64, len: u64) -> SysResult<Shared> {
        if !self.shared_files.contains_key(&ino) {
            let file = self.keep_open(ino)?;
            self.shared_files.insert(ino, SharedFile { pages: Shared::default(), _file: file });
        }
        let object = self.shared_files[&ino].pages.clone();
        let size = self.vfs.size(ino)?;
        for page in at / PAGE..at.saturating_add(len).min(size).div_ceil(PAGE) {
            if !object.borrow().contains_key(&page) {
                let f = self.pool.alloc().ok_or(Errno::Nomem)?;
                self.vfs.read_at(ino, page * PAGE, self.pool.page_mut(f))?;
                object.borrow_mut().insert(page, f);
            }
        }
        Ok(object)
    }

    /// The file behind a shared object.
    pub(crate) fn file_of(&self, object: &Shared) -> Option<Ino> {
        self.shared_files.iter().find(|(_, s)| Rc::ptr_eq(&s.pages, object)).map(|(ino, _)| *ino)
    }

    /// Write what programs changed through shared mappings back to the file.
    pub(crate) fn write_back(&mut self, ino: Ino) {
        let Some(s) = self.shared_files.get(&ino) else { return };
        let size = self.vfs.size(ino).unwrap_or(0);
        let mut old = [0; PAGE as usize];
        for (page, f) in s.pages.borrow().iter() {
            let at = page * PAGE;
            let n = size.saturating_sub(at).min(PAGE) as usize;
            let new = &self.pool.page(*f)[..n];
            if n > 0 && self.vfs.read_at(ino, at, &mut old[..n]).is_ok() && old[..n] != *new {
                // The size stays the same, so this cannot run out of space.
                let _ = self.vfs.write_at(ino, at, new);
            }
        }
    }

    /// Show a change of the file in its shared mappings.
    pub(crate) fn reread(&mut self, ino: Ino) {
        let Some(s) = self.shared_files.get(&ino) else { return };
        for (page, f) in s.pages.borrow().iter() {
            let to = self.pool.page_mut(*f);
            let n = self.vfs.read_at(ino, page * PAGE, to).unwrap_or(0);
            to[n..].fill(0);
        }
    }

    /// Write back every shared mapping, so that saving includes it.
    pub fn write_back_all(&mut self) {
        let all: Vec<Ino> = self.shared_files.keys().copied().collect();
        all.into_iter().for_each(|ino| self.write_back(ino));
    }

    /// Finish with files that are no longer mapped.
    pub(crate) fn close_unmapped(&mut self) {
        let unused = |s: &SharedFile| Rc::strong_count(&s.pages) == 1;
        let done: Vec<Ino> = self.shared_files.iter().filter(|(_, s)| unused(s)).map(|(ino, _)| *ino).collect();
        for ino in done {
            self.write_back(ino);
            if let Some(s) = self.shared_files.remove(&ino) {
                s.pages.take().into_values().for_each(|f| self.pool.release(f));
            }
        }
        for ino in self.closing.take() {
            let _ = self.vfs.close(ino);
        }
    }
}
