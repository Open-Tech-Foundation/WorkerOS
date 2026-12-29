//! Things that happen on their own: timers, and changes to watched files.

use crate::file::{Chan, Kind, OpenFile, Timer, Watcher};
use crate::signal::{Info, SIGALRM};
use crate::system::System;
use crate::vfs::{change, FsEvent, Ino, Vfs};
use std::rc::Rc;

const IN_ISDIR: u32 = 0x4000_0000;
const IN_ONESHOT: u32 = 0x8000_0000;
pub(crate) const IN_IGNORED: u32 = 0x8000;
const IN_Q_OVERFLOW: u32 = 0x4000;
/// Events a watcher may leave unread.
const MAX_EVENTS: usize = 16384;

impl Watcher {
    pub(crate) fn push(&self, wd: i32, mask: u32, cookie: u32, name: &str) {
        let mut queue = self.queue.borrow_mut();
        if queue.len() > MAX_EVENTS {
            return;
        }
        let (wd, mask) = if queue.len() == MAX_EVENTS { (-1, IN_Q_OVERFLOW) } else { (wd, mask) };
        let pad = if name.is_empty() { 0 } else { (name.len() + 1).next_multiple_of(16) };
        let mut e = wd.to_le_bytes().to_vec();
        e.extend([mask, cookie, pad as u32].map(u32::to_le_bytes).concat());
        e.extend_from_slice(name.as_bytes());
        e.resize(16 + pad, 0);
        if queue.back() != Some(&e) {
            queue.push_back(e);
            self.changes.set(self.changes.get() + 1);
        }
    }
}

impl System {
    /// When the next timer is due, on the monotonic clock.
    pub(crate) fn next_timer(&self) -> Option<u64> {
        let timers = self.timers.iter().filter_map(|t| t.upgrade()?.next.get());
        timers.chain(self.procs.values().filter_map(|p| p.alarm.map(|a| a.0))).min()
    }

    /// Act on timers that are due.
    pub(crate) fn fire_timers(&mut self, now: u64) {
        if self.next_timer().is_none_or(|t| t > now) {
            return;
        }
        // How often a timer is due, and when it is due again.
        let due = |next: u64, interval: u64| match (now - next).checked_div(interval) {
            None => (1, None),
            Some(more) => (1 + more, Some(next + (1 + more) * interval)),
        };
        self.timers.retain(|t| t.strong_count() > 0);
        let timers: Vec<Rc<Timer>> = self.timers.iter().filter_map(|t| t.upgrade()).collect();
        for t in timers {
            if let Some(at) = t.next.get().filter(|at| *at <= now) {
                let (times, next) = due(at, t.interval.get());
                t.next.set(next);
                t.count.set(t.count.get() + times);
                t.changes.set(t.changes.get() + 1);
                self.wake(Chan::Event(t.id));
            }
        }
        let mut alarms = Vec::new();
        for (pid, p) in &mut self.procs {
            if let Some((at, interval)) = p.alarm.filter(|a| a.0 <= now) {
                p.alarm = due(at, interval).1.map(|next| (next, interval));
                alarms.push(*pid);
            }
        }
        for pid in alarms {
            self.signal_process(pid, SIGALRM, Info { code: 0x80, ..Default::default() });
        }
    }

    pub(crate) fn has_watchers(&mut self) -> bool {
        self.watchers.retain(|w| w.strong_count() > 0);
        self.vfs.watched = !self.watchers.is_empty();
        self.vfs.watched
    }

    /// Pass recorded changes to the programs that watch for them.
    pub(crate) fn report_changes(&mut self) {
        if self.vfs.events.is_empty() {
            return;
        }
        let events = std::mem::take(&mut self.vfs.events);
        let watchers: Vec<Rc<Watcher>> = self.watchers.iter().filter_map(|w| w.upgrade()).collect();
        for w in watchers {
            let before = w.changes.get();
            for e in &events {
                self.report(&w, e);
            }
            if w.changes.get() != before {
                self.wake(Chan::Event(w.id));
            }
        }
    }

    fn report(&self, w: &Watcher, e: &FsEvent) {
        let mut ended = Vec::new();
        for (wd, (ino, wanted)) in w.watches.borrow().iter() {
            let dir = if e.is_dir { IN_ISDIR } else { 0 };
            let mut found = false;
            let mut tell = |name: &str| {
                if wanted & e.mask != 0 {
                    w.push(*wd, e.mask | dir, e.cookie, name);
                    found = true;
                }
            };
            match &e.entry {
                Some((at, name)) if at == ino => tell(name),
                Some(_) => {}
                None => {
                    let itself = e.ino == *ino;
                    if itself {
                        tell("");
                    } else if e.mask & (change::DELETE_SELF | change::MOVE_SELF) == 0 {
                        // A change to a file is reported to its directory by name.
                        self.names_in(*ino, e.ino).iter().for_each(|n| tell(n));
                    }
                    if itself && e.mask == change::DELETE_SELF {
                        ended.push(*wd);
                    }
                }
            }
            if found && wanted & IN_ONESHOT != 0 && !ended.contains(wd) {
                ended.push(*wd);
            }
        }
        for wd in ended {
            w.watches.borrow_mut().remove(&wd);
            w.push(wd, IN_IGNORED, 0, "");
        }
    }

    fn names_in(&self, dir: Ino, ino: Ino) -> Vec<String> {
        let list = self.vfs.readdir_ino(dir).unwrap_or_default();
        list.into_iter().filter(|e| e.ino == ino).map(|e| e.name).collect()
    }

    /// Note that a file opened for writing was closed.
    pub(crate) fn closed(&mut self, f: &OpenFile) {
        if let (Kind::File(ino), true) = (&f.kind, f.can_write()) {
            self.vfs.changed(change::CLOSE_WRITE, *ino);
        }
    }
}
