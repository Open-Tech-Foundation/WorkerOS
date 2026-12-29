//! Open files of every kind: regular files, pipes, sockets, terminals, devices,
//! event counters, timers, file watchers and epoll sets.
//!
//! An [`OpenFile`] is what Linux calls an open file description. `dup` and `fork`
//! share it, so they also share its position and flags.

use crate::errno::{Errno, SysResult};
use crate::host::Stream;
use crate::tty::Tty;
use crate::vfs::Ino;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::rc::{Rc, Weak};

pub const O_WRONLY: u32 = 1;
pub const O_RDWR: u32 = 2;
pub const O_CREAT: u32 = 0x40;
pub const O_EXCL: u32 = 0x80;
pub const O_NOCTTY: u32 = 0x100;
pub const O_TRUNC: u32 = 0x200;
pub const O_APPEND: u32 = 0x400;
pub const O_NONBLOCK: u32 = 0x800;
pub const O_DIRECTORY: u32 = 0x4000;
pub const O_NOFOLLOW: u32 = 0x8000;
pub const O_CLOEXEC: u32 = 0x8_0000;
pub const O_PATH: u32 = 0x20_0000;
pub const O_TMPFILE: u32 = 0x40_0000;

pub const POLLIN: u32 = 1;
pub const POLLOUT: u32 = 4;
pub const POLLERR: u32 = 8;
pub const POLLHUP: u32 = 0x10;
pub const POLLNVAL: u32 = 0x20;
pub const POLLRDHUP: u32 = 0x2000;

/// Something a thread can wait for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chan {
    /// Input from the host.
    Input,
    Pipe(u32),
    /// An event counter, a timer or a file watcher.
    Event(u32),
    Tty(u32),
    /// A file lock was released.
    Lock,
    /// A child of this process changed state.
    Child(u32),
    /// File contents were loaded, or files were saved.
    Storage,
    /// A process sharing our memory released it (`vfork`).
    Vfork(u32),
}

pub const PIPE_CAPACITY: usize = 64 * 1024;
/// Writes up to this size are never split.
pub const PIPE_BUF: usize = 4096;

#[derive(Debug, Default)]
pub struct Pipe {
    pub id: u32,
    pub data: RefCell<VecDeque<u8>>,
    pub readers: Cell<u32>,
    pub writers: Cell<u32>,
    /// Counts state changes, for edge-triggered epoll.
    pub changes: Cell<u64>,
}

#[derive(Debug, Default)]
pub struct Counter {
    pub id: u32,
    pub value: Cell<u64>,
    pub semaphore: bool,
    pub changes: Cell<u64>,
}

/// One end of a socket pair: a pipe in each direction.
#[derive(Debug)]
pub struct Socket {
    pub rx: Rc<Pipe>,
    pub tx: Rc<Pipe>,
    /// `shutdown` ended this direction.
    pub no_read: Cell<bool>,
    pub no_write: Cell<bool>,
}
impl Socket {
    pub fn stop_reading(&self) {
        if !self.no_read.replace(true) {
            self.rx.readers.set(self.rx.readers.get() - 1);
            self.rx.changes.set(self.rx.changes.get() + 1);
        }
    }
    pub fn stop_writing(&self) {
        if !self.no_write.replace(true) {
            self.tx.writers.set(self.tx.writers.get() - 1);
            self.tx.changes.set(self.tx.changes.get() + 1);
        }
    }
}

#[derive(Debug, Default)]
pub struct Timer {
    pub id: u32,
    /// Its absolute times are on the wall clock.
    pub realtime: bool,
    /// When it is due next, on the monotonic clock.
    pub next: Cell<Option<u64>>,
    /// Zero for a timer that runs once.
    pub interval: Cell<u64>,
    /// Times it was due since it was last read.
    pub count: Cell<u64>,
    pub changes: Cell<u64>,
}

/// Watches files: what `inotify_init1` gives.
#[derive(Debug, Default)]
pub struct Watcher {
    pub id: u32,
    pub queue: RefCell<VecDeque<Vec<u8>>>,
    /// The file or directory and the wanted events of each watch.
    pub watches: RefCell<BTreeMap<i32, (Ino, u32)>>,
    pub last: Cell<i32>,
    pub changes: Cell<u64>,
}

/// A terminal and the programs attached to it.
#[derive(Debug, Default)]
pub struct Terminal {
    pub id: u32,
    pub tty: RefCell<Tty>,
    /// The session that has this as its controlling terminal, or 0.
    pub session: Cell<u32>,
    /// The foreground process group, or 0.
    pub foreground: Cell<u32>,
    /// Output waiting for the master side. `None` for the host's console.
    pub master: Option<RefCell<VecDeque<u8>>>,
    pub masters: Cell<u32>,
    pub slaves: Cell<u32>,
    /// Whether a slave was ever opened: until then the master is not hung up.
    pub used: Cell<bool>,
    pub changes: Cell<u64>,
}

#[derive(Debug, Clone)]
pub struct Interest {
    pub file: Weak<OpenFile>,
    pub events: u32,
    pub data: u64,
    /// The file's change count when last reported, for `EPOLLET`.
    pub seen: Option<u64>,
    /// `EPOLLONESHOT` fired.
    pub spent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub ino: u64,
    pub kind: u8,
}

#[derive(Debug)]
pub enum Kind {
    HostInput,
    HostOutput(Stream),
    File(Ino),
    /// The listing is taken at the first read, so that removing files while
    /// reading does not skip entries.
    Dir(Ino, RefCell<Option<Vec<Entry>>>),
    PipeRead(Rc<Pipe>),
    PipeWrite(Rc<Pipe>),
    Socket(Socket),
    Timer(Rc<Timer>),
    Watcher(Rc<Watcher>),
    /// Text made by the kernel when it was opened: files in `/proc`.
    Text(Vec<u8>),
    Event(Counter),
    Epoll(RefCell<BTreeMap<i32, Interest>>),
    Terminal(Rc<Terminal>),
    Master(Rc<Terminal>),
    Null,
    Zero,
    Full,
    Random,
}

#[derive(Debug)]
pub struct OpenFile {
    pub kind: Kind,
    pub path: String,
    pub pos: Cell<u64>,
    /// Access mode, `O_APPEND` and `O_NONBLOCK`.
    pub flags: Cell<u32>,
}

impl OpenFile {
    pub fn new(kind: Kind, path: &str, flags: u32) -> Rc<OpenFile> {
        match &kind {
            Kind::PipeRead(p) => p.readers.set(p.readers.get() + 1),
            Kind::PipeWrite(p) => p.writers.set(p.writers.get() + 1),
            Kind::Socket(s) => {
                s.rx.readers.set(s.rx.readers.get() + 1);
                s.tx.writers.set(s.tx.writers.get() + 1);
            }
            Kind::Terminal(t) => {
                t.slaves.set(t.slaves.get() + 1);
                t.used.set(true);
            }
            Kind::Master(t) => t.masters.set(t.masters.get() + 1),
            _ => {}
        }
        Rc::new(OpenFile { kind, path: path.into(), pos: Cell::new(0), flags: Cell::new(flags) })
    }
    pub fn can_read(&self) -> bool {
        self.flags.get() & 3 != O_WRONLY
    }
    pub fn can_write(&self) -> bool {
        self.flags.get() & 3 != 0
    }
    pub fn nonblocking(&self) -> bool {
        self.flags.get() & O_NONBLOCK != 0
    }

    /// Current readiness as poll bits.
    pub fn ready(&self, host_input: bool) -> u32 {
        let when = |b: bool, v: u32| if b { v } else { 0 };
        match &self.kind {
            Kind::HostInput => when(host_input, POLLIN),
            Kind::HostOutput(_) => POLLOUT,
            Kind::PipeRead(p) => when(!p.data.borrow().is_empty(), POLLIN) | when(p.writers.get() == 0, POLLHUP),
            Kind::PipeWrite(p) => {
                when(PIPE_CAPACITY - p.data.borrow().len() >= PIPE_BUF, POLLOUT) | when(p.readers.get() == 0, POLLERR)
            }
            Kind::Socket(s) => {
                let ended = s.no_read.get() || s.rx.writers.get() == 0;
                let refused = s.no_write.get() || s.tx.readers.get() == 0;
                let room = PIPE_CAPACITY - s.tx.data.borrow().len() >= PIPE_BUF;
                when(ended || !s.rx.data.borrow().is_empty(), POLLIN)
                    | when(ended, POLLRDHUP)
                    | when(refused || room, POLLOUT)
                    | when(ended && refused, POLLHUP)
            }
            Kind::Timer(t) => when(t.count.get() > 0, POLLIN),
            Kind::Watcher(w) => when(!w.queue.borrow().is_empty(), POLLIN),
            Kind::Event(c) => when(c.value.get() > 0, POLLIN) | when(c.value.get() < u64::MAX - 1, POLLOUT),
            Kind::Epoll(set) => {
                when(set.borrow().values().any(|i| !i.spent && i.current(host_input) != 0), POLLIN)
            }
            Kind::Terminal(t) => {
                let hung = t.master.is_some() && t.masters.get() == 0;
                when(t.tty.borrow().readable() || hung, POLLIN) | POLLOUT | when(hung, POLLHUP)
            }
            Kind::Master(t) => {
                let waiting = t.master.as_ref().is_some_and(|m| !m.borrow().is_empty());
                when(waiting, POLLIN) | POLLOUT | when(t.used.get() && t.slaves.get() == 0, POLLHUP)
            }
            _ => POLLIN | POLLOUT,
        }
    }

    /// A number that changes whenever something happens to the file.
    pub fn changes(&self) -> u64 {
        match &self.kind {
            Kind::PipeRead(p) | Kind::PipeWrite(p) => p.changes.get(),
            Kind::Socket(s) => s.rx.changes.get() + s.tx.changes.get(),
            Kind::Timer(t) => t.changes.get(),
            Kind::Watcher(w) => w.changes.get(),
            Kind::Event(c) => c.changes.get(),
            Kind::Terminal(t) | Kind::Master(t) => t.changes.get(),
            _ => 0,
        }
    }

    /// What to wait for until readiness may change.
    pub fn channels(&self, out: &mut Vec<Chan>) {
        match &self.kind {
            Kind::HostInput => out.push(Chan::Input),
            Kind::PipeRead(p) | Kind::PipeWrite(p) => out.push(Chan::Pipe(p.id)),
            Kind::Socket(s) => out.extend([Chan::Pipe(s.rx.id), Chan::Pipe(s.tx.id)]),
            Kind::Timer(t) => out.push(Chan::Event(t.id)),
            Kind::Watcher(w) => out.push(Chan::Event(w.id)),
            Kind::Event(c) => out.push(Chan::Event(c.id)),
            Kind::Terminal(t) | Kind::Master(t) => out.push(Chan::Tty(t.id)),
            Kind::Epoll(set) => {
                set.borrow().values().filter_map(|i| i.file.upgrade()).for_each(|f| f.channels(out))
            }
            _ => {}
        }
    }
}

impl Interest {
    /// The requested events that hold now.
    pub fn current(&self, host_input: bool) -> u32 {
        self.file.upgrade().map_or(0, |f| f.ready(host_input) & (self.events | POLLERR | POLLHUP))
    }
}

/// A process's descriptor table.
#[derive(Debug, Clone, Default)]
pub struct Files {
    slots: Vec<Option<(Rc<OpenFile>, bool)>>,
}

impl Files {
    pub fn get(&self, fd: u64) -> SysResult<&Rc<OpenFile>> {
        self.slot(fd).map(|s| &s.0)
    }
    fn slot(&self, fd: u64) -> SysResult<&(Rc<OpenFile>, bool)> {
        // Descriptors are 32-bit; the upper half of the register is ignored.
        let i = usize::try_from(fd as i32).map_err(|_| Errno::Badf)?;
        self.slots.get(i).and_then(Option::as_ref).ok_or(Errno::Badf)
    }
    /// One more than the highest descriptor ever used.
    pub fn count(&self) -> usize {
        self.slots.len()
    }
    pub fn cloexec(&self, fd: u64) -> SysResult<bool> {
        self.slot(fd).map(|s| s.1)
    }
    pub fn set_cloexec(&mut self, fd: u64, on: bool) -> SysResult<()> {
        self.slot(fd)?;
        if let Some(Some(s)) = self.slots.get_mut(fd as u32 as usize) {
            s.1 = on;
        }
        Ok(())
    }
    /// The lowest free descriptor at or above `from`.
    pub fn next(&self, from: usize, limit: usize) -> SysResult<usize> {
        let fd = (from..self.slots.len()).find(|&i| self.slots[i].is_none()).unwrap_or(self.slots.len().max(from));
        if fd < limit { Ok(fd) } else { Err(Errno::Mfile) }
    }
    /// Install a file, returning what was there.
    pub fn put(&mut self, fd: usize, file: Rc<OpenFile>, cloexec: bool) -> Option<Rc<OpenFile>> {
        if fd >= self.slots.len() {
            self.slots.resize(fd + 1, None);
        }
        self.slots[fd].replace((file, cloexec)).map(|s| s.0)
    }
    pub fn take(&mut self, fd: u64) -> SysResult<Rc<OpenFile>> {
        self.slot(fd)?;
        self.slots[fd as u32 as usize].take().map(|s| s.0).ok_or(Errno::Badf)
    }
    /// Remove every descriptor, or only those marked close-on-exec.
    pub fn drain(&mut self, only_cloexec: bool) -> Vec<Rc<OpenFile>> {
        self.slots.iter_mut().filter_map(|s| s.take_if(|s| s.1 || !only_cloexec)).map(|s| s.0).collect()
    }
}
