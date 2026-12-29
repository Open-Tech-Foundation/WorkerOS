//! File locks: `flock`, and record locks through `fcntl`.

use crate::file::{Chan, OpenFile};
use crate::system::System;
use crate::vfs::Ino;
use std::rc::Rc;

/// Who holds a lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owner {
    Process(u32),
    /// An open file description, by address.
    File(usize),
}
impl Owner {
    pub fn of(f: &Rc<OpenFile>) -> Owner {
        Owner::File(Rc::as_ptr(f) as usize)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Lock {
    pub ino: Ino,
    /// `flock` and record locks do not affect each other.
    pub whole: bool,
    pub owner: Owner,
    pub exclusive: bool,
    pub start: u64,
    /// First byte after it.
    pub end: u64,
}
impl Lock {
    fn touches(&self, o: &Lock) -> bool {
        self.ino == o.ino && self.whole == o.whole && self.start < o.end && o.start < self.end
    }
}

impl System {
    /// A lock that prevents this one.
    pub(crate) fn lock_conflict(&self, new: &Lock) -> Option<Lock> {
        let against = |l: &&Lock| l.touches(new) && l.owner != new.owner && (l.exclusive || new.exclusive);
        self.locks.iter().filter(against).min_by_key(|l| l.start).copied()
    }

    /// Replace the owner's locks in the range: with the new one, or with nothing.
    pub(crate) fn set_lock(&mut self, new: Lock, held: bool) {
        for l in std::mem::take(&mut self.locks) {
            if l.owner != new.owner || !l.touches(&new) {
                self.locks.push(l);
                continue;
            }
            if l.start < new.start {
                self.locks.push(Lock { end: new.start, ..l });
            }
            if l.end > new.end {
                self.locks.push(Lock { start: new.end, ..l });
            }
        }
        if held {
            self.locks.push(new);
        }
        self.wake(Chan::Lock);
    }

    /// Drop an owner's locks, on one file or on all.
    pub(crate) fn unlock(&mut self, owner: Owner, ino: Option<Ino>) {
        let before = self.locks.len();
        self.locks.retain(|l| l.owner != owner || ino.is_some_and(|i| i != l.ino));
        if self.locks.len() != before {
            self.wake(Chan::Lock);
        }
    }
}
