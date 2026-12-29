//! The running system: processes, threads and the scheduler. See `SPEC.md` §3.
//!
//! Threads take turns on the CPU in short slices. A system call never blocks
//! inside the kernel: a thread that must wait is put back on its `svc`
//! instruction with a list of things to wait for, and repeats the call when one of
//! them happens. So calls are written as if nobody waited, and any wait can be
//! interrupted by a signal.

use crate::elf::{self, LoadError};
use crate::errno::{Errno, SysResult};
use crate::hosted::{Ended, Hosted};
use crate::file::{Chan, Files, Kind, OpenFile, Pipe, Terminal, Timer, Watcher, O_RDWR, O_WRONLY};
use crate::host::{Host, Input, Stream};
use crate::locks::{Lock, Owner};
use crate::mapped::SharedFile;
use crate::mm::{AddressSpace, FramePool, MapKind, Memory, Prot, WordKey, PAGE};
use crate::signal::{self, Action, AltStack, Default_, Info, Pending};
use crate::sys;
use crate::tty::Winsize;
use crate::vfs::{path, FileType, Ino, MemVfs, OpenOptions, Vfs};
use std::cell::{Cell, RefCell};
use crate::hash::Hash;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::{Rc, Weak};
use workeros_cpu::{Access, BlockCache, Cpu, Exit};

/// Limits and settings, fixed at boot.
#[derive(Debug, Clone)]
pub struct Config {
    /// Real memory for all programs together.
    pub max_memory: u64,
    /// Open files per process.
    pub max_files: usize,
    /// Processes and threads together.
    pub max_threads: usize,
    /// Give the first program a terminal instead of plain streams.
    pub console: bool,
    /// The host saves files, so `fsync` waits for it: see [`System::saved`].
    pub saves: bool,
    /// Instructions a thread may run before another gets a turn.
    pub slice: u64,
}
impl Default for Config {
    fn default() -> Self {
        Config { max_memory: 1 << 30, max_files: 1024, max_threads: 4096, console: false, saves: false, slice: 50_000 }
    }
}

/// Why [`System::run`] returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The budget is used up; there is more to do.
    Running,
    /// Every thread waits. Run again when there is input, or when the monotonic
    /// clock reaches `until`.
    Idle { until: Option<u64> },
    /// The first program ended. Everything else is stopped too.
    Exited(i32),
    Killed { signal: u8, why: String },
}

pub(crate) const STACK_TOP: u64 = 0xffff_f000_0000;
pub(crate) const STACK_SIZE: u64 = 8 << 20;
/// Mappings without a fixed address go below this.
pub(crate) const MMAP_TOP: u64 = STACK_TOP - (1 << 30);
/// A page that calls `rt_sigreturn`, for handlers without their own.
const TRAMPOLINE: u64 = STACK_TOP + 0x10_0000;
pub(crate) const UID: u32 = 1000;

pub(crate) struct Space {
    pub mem: AddressSpace,
    pub cache: BlockCache,
    /// Processes using it: more than one only during `vfork`.
    users: u32,
}

pub(crate) struct Process {
    pub ppid: u32,
    pub pgid: u32,
    pub sid: u32,
    pub space: u32,
    pub files: Files,
    pub max_files: usize,
    pub cwd: String,
    pub umask: u32,
    pub exe: String,
    pub argv: Vec<String>,
    pub brk_start: u64,
    pub brk: u64,
    pub actions: [Action; 64],
    pub pending: Pending,
    pub terminal: Option<Rc<Terminal>>,
    /// Stopped by this signal.
    pub stopped: Option<u8>,
    /// A stop or continue that the parent has not collected yet.
    pub news: Option<u32>,
    /// The exit status, once ended: a zombie until the parent collects it.
    pub status: Option<u32>,
    pub threads: u32,
    /// The signal its end sends to the parent.
    pub exit_signal: u8,
    pub executed: bool,
    /// Time on the CPU, own and of collected children.
    pub cpu_ns: u64,
    pub children_ns: u64,
    /// When `SIGALRM` is due, and the time between repeats: `setitimer`.
    pub alarm: Option<(u64, u64)>,
    pub started: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    Ready,
    Blocked(Vec<Chan>),
    /// Waits for a futex word: its key, wake bits, and arrival order.
    Futex(u32, WordKey, u32, u64),
    /// Its process is stopped.
    Held,
}

pub(crate) struct Thread {
    pub tid: u32,
    pub pid: u32,
    pub cpu: Cpu,
    state: State,
    pub mask: u64,
    /// The mask to restore after a call that changes it while waiting.
    pub saved_mask: Option<u64>,
    pub alt: AltStack,
    pub pending: Pending,
    /// When the current call gives up, on the monotonic clock.
    pub deadline: Option<u64>,
    /// The file system change `fsync` waits to see saved.
    pub save_point: Option<u64>,
    /// Bytes the current call has already written.
    pub progress: u64,
    /// On its `svc` instruction, about to repeat a call.
    repeating: bool,
    pub clear_tid: u64,
    /// Set with `prctl`: at most 15 bytes.
    pub name: Vec<u8>,
    /// The child we wait for, after `vfork`.
    pub vfork: Option<u32>,
}

/// How a system call ends when it does not return a value.
pub(crate) enum Stop {
    Error(Errno),
    /// Repeat the call when one of these happens, or at the thread's deadline.
    Wait(Vec<Chan>),
    WaitWord(WordKey, u32),
    /// The registers are already as they should be.
    Resume,
    /// The thread has ended.
    Gone,
}
impl From<Errno> for Stop {
    fn from(e: Errno) -> Self {
        Stop::Error(e)
    }
}

pub struct System {
    pub vfs: MemVfs,
    pub(crate) pool: FramePool,
    pub(crate) spaces: BTreeMap<u32, Space>,
    pub(crate) procs: BTreeMap<u32, Process>,
    /// Every thread except the one running now.
    pub(crate) threads: BTreeMap<u32, Thread>,
    queue: VecDeque<u32>,
    pub(crate) terminals: BTreeMap<u32, Rc<Terminal>>,
    console: Option<Rc<Terminal>>,
    console_eof: bool,
    pub(crate) config: Config,
    next_id: u32,
    next_object: u32,
    order: u64,
    init: u32,
    finished: Option<(u32, String)>,
    /// Programs started by the host, and their ends of the streams.
    pub(crate) hosted: BTreeMap<u32, Hosted>,
    pub(crate) ended: VecDeque<Ended>,
    /// File contents that programs wait for.
    wanted: BTreeSet<Hash>,
    /// Contents that could not be loaded; each fails one call.
    broken: BTreeSet<Hash>,
    pub(crate) shared_files: BTreeMap<Ino, SharedFile>,
    /// Files whose last mapping went away.
    pub(crate) closing: Rc<RefCell<Vec<Ino>>>,
    pub(crate) locks: Vec<Lock>,
    pub(crate) timers: Vec<Weak<Timer>>,
    pub(crate) watchers: Vec<Weak<Watcher>>,
    pub(crate) saved_point: u64,
    pub(crate) save_wanted: bool,
    /// Instructions run by all programs.
    pub executed: u64,
}

/// Device files: name, type bits and device numbers.
pub(crate) const DEVICES: [(&str, u64); 7] = [
    ("null", 0x103),
    ("zero", 0x105),
    ("full", 0x107),
    ("random", 0x108),
    ("urandom", 0x109),
    ("tty", 0x500),
    ("ptmx", 0x502),
];

impl System {
    pub fn new(config: Config) -> System {
        let mut vfs = MemVfs::new();
        // These can only fail for lack of space, which a new file system has.
        for d in ["/bin", "/dev", "/dev/pts", "/dev/shm", "/proc", "/proc/self", "/proc/self/fd", "/tmp"] {
            let _ = vfs.mkdir(d);
        }
        for (name, _) in DEVICES {
            let made = vfs.open(&format!("/dev/{name}"), OpenOptions { create: true, ..Default::default() });
            let _ = made.and_then(|ino| vfs.close(ino));
        }
        let _ = vfs.symlink("/proc/self/fd", "/dev/fd");
        System {
            vfs,
            pool: FramePool::new(config.max_memory),
            spaces: BTreeMap::new(),
            procs: BTreeMap::new(),
            threads: BTreeMap::new(),
            queue: VecDeque::new(),
            terminals: BTreeMap::new(),
            console: None,
            console_eof: false,
            config,
            next_id: 1,
            next_object: 1,
            order: 0,
            init: 0,
            finished: None,
            hosted: BTreeMap::new(),
            ended: VecDeque::new(),
            wanted: BTreeSet::new(),
            broken: BTreeSet::new(),
            shared_files: BTreeMap::new(),
            closing: Rc::default(),
            locks: Vec::new(),
            timers: Vec::new(),
            watchers: Vec::new(),
            saved_point: 0,
            save_wanted: false,
            executed: 0,
        }
    }

    /// Put a file into the file system, creating its directories.
    pub fn install(&mut self, at: &str, data: &[u8], mode: u32) -> SysResult<()> {
        let mut dir = String::new();
        if let Some((parent, _)) = path::split(at) {
            for c in path::components(parent) {
                dir = format!("{dir}/{c}");
                match self.vfs.mkdir(&dir) {
                    Ok(_) | Err(Errno::Exist) => {}
                    Err(e) => return Err(e),
                }
            }
        }
        let ino = self.vfs.open(at, OpenOptions { create: true, truncate: true, ..Default::default() })?;
        self.vfs.write_at(ino, 0, data)?;
        self.vfs.set_mode(ino, mode)?;
        self.vfs.close(ino)
    }

    /// Real memory in use by programs, in bytes.
    pub fn memory_used(&self) -> u64 {
        self.pool.used()
    }

    /// The most real memory programs have used at once, in bytes.
    pub fn memory_peak(&self) -> u64 {
        self.pool.peak()
    }

    pub(crate) fn new_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// An id for anything that is not a process or thread.
    pub(crate) fn new_object(&mut self) -> u32 {
        let id = self.next_object;
        self.next_object += 1;
        id
    }

    /// Start the first program. The system ends when it does.
    pub fn start(&mut self, exe: &str, argv: &[&str], env: &[&str], host: &mut dyn Host) -> Result<(), LoadError> {
        let id = self.new_id();
        let mut files = Files::default();
        let mut terminal = None;
        if self.config.console {
            let t = Rc::new(Terminal { id: 0, session: Cell::new(id), foreground: Cell::new(id), ..Default::default() });
            self.terminals.insert(0, t.clone());
            let f = OpenFile::new(Kind::Terminal(t.clone()), "/dev/pts/0", O_RDWR);
            (0..3).for_each(|fd| drop(files.put(fd, f.clone(), false)));
            self.console = Some(t.clone());
            terminal = Some(t);
        } else {
            files.put(0, OpenFile::new(Kind::HostInput, "/dev/stdin", 0), false);
            files.put(1, OpenFile::new(Kind::HostOutput(Stream::Out), "/dev/stdout", O_WRONLY), false);
            files.put(2, OpenFile::new(Kind::HostOutput(Stream::Err), "/dev/stderr", O_WRONLY), false);
        }
        let argv = argv.iter().map(|s| s.as_bytes().to_vec()).collect();
        let env: Vec<Vec<u8>> = env.iter().map(|s| s.as_bytes().to_vec()).collect();
        let image = self.load_image("/", exe, argv, &env, host)?;
        self.begin(id, "/", files, terminal, image);
        self.init = id;
        Ok(())
    }

    /// Add a process that is not anyone's child.
    pub(crate) fn begin(&mut self, id: u32, cwd: &str, files: Files, terminal: Option<Rc<Terminal>>, image: Image) {
        let mut p = Process {
            ppid: 0,
            pgid: id,
            sid: id,
            space: 0,
            files,
            max_files: self.config.max_files,
            cwd: cwd.into(),
            umask: 0o022,
            exe: String::new(),
            argv: Vec::new(),
            brk_start: 0,
            brk: 0,
            actions: [Action::default(); 64],
            pending: Pending::default(),
            terminal,
            stopped: None,
            news: None,
            status: None,
            threads: 1,
            exit_signal: 0,
            executed: true,
            cpu_ns: 0,
            children_ns: 0,
            alarm: None,
            started: 0,
        };
        let mut t = Thread::new(id, id);
        self.become_image(&mut p, &mut t, image);
        self.procs.insert(id, p);
        self.add_thread(t);
    }

    // ---- contents that are loaded on demand, and saving ----

    /// Ask the host for file contents. An error means loading failed before.
    pub(crate) fn want(&mut self, missing: Vec<Hash>) -> SysResult<bool> {
        if missing.is_empty() {
            return Ok(false);
        }
        if missing.iter().any(|h| self.broken.remove(h)) {
            return Err(Errno::Io);
        }
        self.wanted.extend(missing);
        Ok(true)
    }

    /// Make sure a whole file is loaded. Returns false if the host must load
    /// contents first.
    pub fn load_file(&mut self, ino: usize) -> SysResult<bool> {
        let missing = self.vfs.missing_for_read(ino, 0, u64::MAX);
        self.want(missing).map(|waits| !waits)
    }

    /// File contents the host should load now. Answer with [`System::loaded`].
    pub fn take_wanted(&mut self) -> Vec<Hash> {
        std::mem::take(&mut self.wanted).into_iter().collect()
    }

    /// Wake programs after loading contents. `failed` could not be loaded.
    pub fn loaded(&mut self, failed: &[Hash]) {
        self.broken.extend(failed);
        self.wake(Chan::Storage);
    }

    /// Whether a program waits for its files to be saved.
    pub fn take_save_wanted(&mut self) -> bool {
        std::mem::take(&mut self.save_wanted)
    }

    /// The host saved the file system as it was at this `vfs.generation()`.
    pub fn saved(&mut self, generation: u64) {
        self.saved_point = generation;
        self.wake(Chan::Storage);
    }

    pub(crate) fn add_thread(&mut self, t: Thread) {
        self.queue.push_back(t.tid);
        self.threads.insert(t.tid, t);
    }

    // ---- the scheduler ----

    /// Run for about `budget` instructions, or until there is nothing to do.
    pub fn run(&mut self, host: &mut dyn Host, budget: u64) -> Event {
        let end = self.executed + budget;
        loop {
            if let Some((status, why)) = &self.finished {
                return match status & 0x7f {
                    0 => Event::Exited((status >> 8) as i32),
                    signal => Event::Killed { signal: signal as u8, why: why.clone() },
                };
            }
            self.poll_host(host);
            let Some(tid) = self.queue.pop_front() else {
                let waits = self.threads.values().filter(|t| t.state != State::Held).filter_map(|t| t.deadline);
                let until = waits.chain(self.next_timer()).min();
                self.write_back_all();
                return Event::Idle { until };
            };
            let Some(mut t) = self.threads.remove(&tid) else { continue };
            if self.procs[&t.pid].stopped.is_some() {
                t.state = State::Held;
                self.threads.insert(tid, t);
                continue;
            }
            let begin = host.monotonic();
            let pid = t.pid;
            if let Some(p) = self.procs.get_mut(&pid).filter(|p| p.started == 0) {
                p.started = begin.max(1);
            }
            if let Some(t) = self.slice(t, host) {
                let tid = t.tid; // `execve` may have changed it
                if t.state == State::Ready {
                    self.queue.push_back(tid);
                }
                self.threads.insert(tid, t);
            }
            if let Some(p) = self.procs.get_mut(&pid) {
                p.cpu_ns += host.monotonic() - begin;
            }
            if self.executed >= end && self.finished.is_none() {
                return Event::Running;
            }
        }
    }

    /// Run one thread for one turn. Returns nothing if it ended.
    fn slice(&mut self, mut t: Thread, host: &mut dyn Host) -> Option<Thread> {
        let limit = t.cpu.executed + self.config.slice;
        while t.cpu.executed < limit {
            if !self.deliver_signals(&mut t, host) {
                return None;
            }
            if self.procs[&t.pid].stopped.is_some() {
                break; // stopped by one of its own signals; held on its next turn
            }
            let space = self.spaces.get_mut(&self.procs[&t.pid].space)?;
            if space.mem.take_code_changed() {
                space.cache.clear();
            }
            let before = t.cpu.executed;
            space.mem.absent = None;
            let mut mem = Memory { space: &mut space.mem, pool: &mut self.pool };
            let exit = t.cpu.run(&mut mem, &mut space.cache, limit - before);
            self.executed += t.cpu.executed - before;
            match exit {
                Exit::Budget => {}
                Exit::Syscall => {
                    t.repeating = false;
                    match sys::syscall(self, &mut t, host) {
                        Err(Stop::Gone) => return None,
                        Err(Stop::Wait(chans)) => {
                            if self.block(&mut t, State::Blocked(chans)) {
                                return Some(t);
                            }
                        }
                        Err(Stop::WaitWord(key, bits)) => {
                            self.order += 1;
                            let space = self.procs[&t.pid].space;
                            let state = State::Futex(space, key, bits, self.order);
                            if self.block(&mut t, state) {
                                return Some(t);
                            }
                        }
                        r => {
                            t.deadline = None;
                            t.save_point = None;
                            t.progress = 0;
                            match r {
                                Ok(v) => t.cpu.s.x[0] = v,
                                Err(Stop::Error(e)) => t.cpu.s.x[0] = -(e.raw() as i64) as u64,
                                _ => {}
                            }
                        }
                    }
                }
                Exit::Fault(_) if space.mem.absent.is_some() => {
                    let addr = space.mem.absent.take().unwrap_or(0);
                    match self.fill(t.pid, addr) {
                        Ok(true) => {}
                        Ok(false) => {
                            t.state = State::Blocked(vec![Chan::Storage]);
                            return Some(t);
                        }
                        Err(_) => {
                            if !self.crash(&mut t, exit, host) {
                                return None;
                            }
                        }
                    }
                }
                stop => {
                    if !self.crash(&mut t, stop, host) {
                        return None;
                    }
                }
            }
        }
        Some(t)
    }

    /// Put a thread to sleep on its call. Returns false if a signal is already
    /// waiting for it.
    fn block(&mut self, t: &mut Thread, state: State) -> bool {
        t.cpu.s.pc -= 4;
        t.repeating = true;
        let pending = t.pending.set | self.procs[&t.pid].pending.set;
        let sleep = t.vfork.is_some() || pending & !t.mask == 0;
        if sleep {
            t.state = state;
        }
        sleep
    }

    /// Bring in host input and wake threads whose time has come.
    fn poll_host(&mut self, host: &mut dyn Host) {
        if let Some(t) = self.console.clone() {
            while !self.console_eof {
                match host.input(4096) {
                    Input::Data(d) => self.type_into(&t, &d, host),
                    Input::Eof => {
                        // The display went away.
                        self.console_eof = true;
                        self.signal_group(t.foreground.get(), signal::SIGHUP, Info::default());
                        self.signal_group(t.session.get(), signal::SIGHUP, Info::default());
                    }
                    Input::Pending => break,
                }
            }
        } else if host.input_ready() {
            self.wake(Chan::Input);
        }
        self.report_changes();
        self.fire_timers(host.monotonic());
        if self.threads.values().any(|t| t.deadline.is_some()) {
            let now = host.monotonic();
            let due = |t: &&mut Thread| t.deadline.is_some_and(|d| d <= now) && t.is_waiting();
            for t in self.threads.values_mut().filter(due) {
                t.state = State::Ready;
                self.queue.push_back(t.tid);
            }
        }
    }

    /// Deliver keys typed at a terminal.
    pub(crate) fn type_into(&mut self, t: &Rc<Terminal>, data: &[u8], host: &mut dyn Host) {
        let typed = t.tty.borrow_mut().input(data);
        self.show(t, &typed.echo, host);
        for n in typed.signals {
            self.signal_group(t.foreground.get(), n, Info { code: 0x80, ..Default::default() });
        }
        t.changes.set(t.changes.get() + 1);
        self.wake(Chan::Tty(t.id));
    }

    /// Send translated output to a terminal's display.
    pub(crate) fn show(&mut self, t: &Terminal, data: &[u8], host: &mut dyn Host) {
        match &t.master {
            _ if data.is_empty() => {}
            None => host.output(Stream::Out, data),
            Some(m) => {
                m.borrow_mut().extend(data);
                t.changes.set(t.changes.get() + 1);
                self.wake(Chan::Tty(t.id));
            }
        }
    }

    /// Tell the console's programs about a new window size.
    pub fn resize(&mut self, size: Winsize) {
        if let Some(t) = self.console.clone() {
            self.resize_terminal(&t, size);
        }
    }
    pub(crate) fn resize_terminal(&mut self, t: &Terminal, size: Winsize) {
        if std::mem::replace(&mut t.tty.borrow_mut().winsize, size) != size {
            self.signal_group(t.foreground.get(), signal::SIGWINCH, Info { code: 0x80, ..Default::default() });
        }
    }

    pub(crate) fn wake(&mut self, chan: Chan) {
        for t in self.threads.values_mut() {
            if matches!(&t.state, State::Blocked(c) if c.contains(&chan)) {
                t.state = State::Ready;
                self.queue.push_back(t.tid);
            }
        }
    }

    /// Wake up to `n` threads waiting for a word, oldest first.
    pub(crate) fn wake_word(&mut self, space: u32, key: WordKey, n: u32, bits: u32) -> u32 {
        let waiting = self.waiters(space, key, bits);
        let mut woken = 0;
        for tid in waiting.into_iter().take(n as usize) {
            if let Some(t) = self.threads.get_mut(&tid) {
                // The call is complete: it returns 0 instead of being repeated.
                t.cpu.s.pc += 4;
                t.cpu.s.x[0] = 0;
                t.repeating = false;
                t.deadline = None;
                t.state = State::Ready;
                self.queue.push_back(tid);
                woken += 1;
            }
        }
        woken
    }

    fn waiters(&self, space: u32, key: WordKey, bits: u32) -> Vec<u32> {
        let mut found: Vec<(u64, u32)> = (self.threads.values())
            .filter_map(|t| match &t.state {
                State::Futex(s, k, b, order) if *k == key && b & bits != 0 => {
                    (matches!(key, WordKey::Shared(..)) || *s == space).then_some((*order, t.tid))
                }
                _ => None,
            })
            .collect();
        found.sort_unstable();
        found.into_iter().map(|f| f.1).collect()
    }

    /// Move waiters to another word without waking them.
    pub(crate) fn requeue_word(&mut self, space: u32, from: WordKey, to: WordKey, n: u32) -> u32 {
        let list = self.waiters(space, from, u32::MAX);
        let moved = list.len().min(n as usize);
        for tid in &list[..moved] {
            if let Some(State::Futex(_, key, ..)) = self.threads.get_mut(tid).map(|t| &mut t.state) {
                *key = to;
            }
        }
        moved as u32
    }

    // ---- signals ----

    /// Send a signal to a whole process. Returns false if it does not exist.
    pub(crate) fn signal_process(&mut self, pid: u32, n: u8, info: Info) -> bool {
        let Some(p) = self.procs.get_mut(&pid) else { return false };
        if p.status.is_some() {
            return true;
        }
        if !p.accept(n) {
            return true;
        }
        p.pending.add(n, info);
        self.after_signal(pid, n, None);
        true
    }

    /// Send a signal to one thread, which must not be the running one.
    pub(crate) fn signal_thread(&mut self, tid: u32, n: u8, info: Info) {
        let Some(pid) = self.threads.get(&tid).map(|t| t.pid) else { return };
        if self.procs.get_mut(&pid).is_some_and(|p| p.accept(n)) {
            if let Some(t) = self.threads.get_mut(&tid) {
                t.pending.add(n, info);
            }
            self.after_signal(pid, n, Some(tid));
        }
    }

    /// Resume a stopped process if needed, and wake a thread to take the signal.
    fn after_signal(&mut self, pid: u32, n: u8, tid: Option<u32>) {
        if matches!(n, signal::SIGCONT | signal::SIGKILL) {
            self.resume(pid, n == signal::SIGCONT);
        }
        let mask = signal::bit(n);
        let fits = |t: &&mut Thread| {
            t.pid == pid && tid.is_none_or(|id| id == t.tid) && t.mask & mask == 0 && t.is_waiting()
        };
        if let Some(t) = self.threads.values_mut().find(fits) {
            t.state = State::Ready;
            self.queue.push_back(t.tid);
        }
    }

    fn resume(&mut self, pid: u32, report: bool) {
        let Some(p) = self.procs.get_mut(&pid) else { return };
        if p.stopped.take().is_none() {
            return;
        }
        let parent = p.ppid;
        if report {
            p.news = Some(0xffff);
        }
        for t in self.threads.values_mut().filter(|t| t.pid == pid && t.state == State::Held) {
            t.state = State::Ready;
            self.queue.push_back(t.tid);
        }
        if report {
            const CLD_CONTINUED: i32 = 6;
            self.tell_parent(parent, pid, CLD_CONTINUED, signal::SIGCONT as u64);
        }
    }

    fn tell_parent(&mut self, parent: u32, child: u32, code: i32, status: u64) {
        let skip = |p: &Process| {
            p.actions[signal::SIGCHLD as usize - 1].flags & signal::SA_NOCLDSTOP != 0
        };
        if self.procs.get(&parent).is_some_and(|p| !skip(p)) {
            let mut info = Info::from_process(code, child, UID);
            info.fields[1] = status;
            self.signal_process(parent, signal::SIGCHLD, info);
        }
        self.wake(Chan::Child(parent));
    }

    /// Send a signal to every process in a group. Returns how many there were.
    pub(crate) fn signal_group(&mut self, pgid: u32, n: u8, info: Info) -> usize {
        let of_group = |(id, p): (&u32, &Process)| (p.pgid == pgid && p.status.is_none()).then_some(*id);
        let list: Vec<u32> = if pgid == 0 { Vec::new() } else { self.procs.iter().filter_map(of_group).collect() };
        for pid in &list {
            if n != 0 {
                self.signal_process(*pid, n, info);
            }
        }
        list.len()
    }

    /// Act on pending signals before a thread runs. Returns false if it ended.
    fn deliver_signals(&mut self, t: &mut Thread, host: &mut dyn Host) -> bool {
        loop {
            let Some(p) = self.procs.get_mut(&t.pid) else { return false };
            // The parent of a `vfork` child shares its stack, so it must not run.
            let mask = if t.vfork.is_some() { !signal::bit(signal::SIGKILL) } else { t.mask };
            let ready = (t.pending.set | p.pending.set) & !mask;
            if ready == 0 {
                // Nothing to handle: a temporary mask from an earlier call ends here.
                if !t.repeating {
                    if let Some(m) = t.saved_mask.take() {
                        t.mask = m;
                        continue;
                    }
                }
                return true;
            }
            let n = if ready & signal::bit(signal::SIGKILL) != 0 {
                signal::SIGKILL
            } else {
                ready.trailing_zeros() as u8 + 1
            };
            let info = if t.pending.set & signal::bit(n) != 0 { t.pending.take(n) } else { p.pending.take(n) };
            let act = if n == signal::SIGKILL { Action::default() } else { p.actions[n as usize - 1] };
            match (act.handler, signal::default_of(n)) {
                (1, _) | (0, Default_::Ignore) => {}
                (0, Default_::Terminate) => {
                    let why = format!("{} (pid {})", signal::name(n), t.pid);
                    self.end_process(t.pid, n as u32, why, host);
                    return false;
                }
                (0, Default_::Stop) => {
                    p.stopped = Some(n);
                    p.news = Some((n as u32) << 8 | 0x7f);
                    let parent = p.ppid;
                    const CLD_STOPPED: i32 = 5;
                    self.tell_parent(parent, t.pid, CLD_STOPPED, n as u64);
                    return true;
                }
                _ => {
                    if act.flags & signal::SA_RESETHAND != 0 {
                        p.actions[n as usize - 1] = Action::default();
                    }
                    if t.repeating {
                        self.interrupt(t, &act, host);
                    }
                    if !self.enter_handler(t, n, info, &act, host) {
                        return false;
                    }
                }
            }
        }
    }

    /// A handler runs in the middle of a call: end the call, or repeat it later.
    fn interrupt(&mut self, t: &mut Thread, act: &Action, host: &dyn Host) {
        t.repeating = false;
        let (nr, a) = (t.cpu.s.x[8], t.cpu.s.x);
        // Calls that wait for time or signals are never repeated.
        let never = matches!(nr, 22 | 72 | 73 | 101 | 115 | 133 | 137);
        if act.flags & signal::SA_RESTART != 0 && !never && t.progress == 0 {
            return;
        }
        t.cpu.s.pc += 4;
        t.cpu.s.x[0] = if t.progress > 0 { t.progress } else { -(Errno::Intr as i64) as u64 };
        t.progress = 0;
        t.save_point = None;
        if let Some(d) = t.deadline.take() {
            // Report the time that was left to sleep.
            let rem = match nr {
                101 => a[1],
                115 if a[1] == 0 => a[3],
                _ => 0,
            };
            if rem != 0 {
                let left = d.saturating_sub(host.monotonic());
                let _ = self.memory(t.pid).write_bytes(rem, &sys::timespec(left));
            }
        }
    }

    fn enter_handler(&mut self, t: &mut Thread, n: u8, info: Info, act: &Action, host: &mut dyn Host) -> bool {
        let old = t.saved_mask.take().unwrap_or(t.mask);
        let mut mem = self.memory(t.pid);
        if signal::enter(&mut t.cpu.s, &mut mem, n, info, act, &t.alt, old, TRAMPOLINE).is_err() {
            let why = format!("{}: no stack left for its handler (pid {})", signal::name(n), t.pid);
            self.end_process(t.pid, signal::SIGSEGV as u32, why, host);
            return false;
        }
        t.mask = signal::mask_during(t.mask, n, act);
        true
    }

    /// The program did something the CPU refused. Returns false if that ended it.
    fn crash(&mut self, t: &mut Thread, stop: Exit, host: &mut dyn Host) -> bool {
        let pc = t.cpu.s.pc;
        let space = &self.spaces[&self.procs[&t.pid].space].mem;
        let (n, code, addr, what) = match stop {
            Exit::Undefined(i) => (signal::SIGILL, 1, pc, format!("unknown instruction {i:08x}")),
            Exit::Break(b) => (signal::SIGTRAP, 1, pc, format!("breakpoint {b:#x}")),
            Exit::Fault(_) if space.out_of_memory() => (signal::SIGKILL, 0, 0, "out of memory".into()),
            Exit::Fault(f) => {
                let verb = match f.access {
                    Access::Read => "read",
                    Access::Write => "write",
                    Access::Execute => "run code at",
                };
                let mapped = space.is_mapped(f.addr, f.addr.saturating_add(1));
                (signal::SIGSEGV, 1 + mapped as i32, f.addr, format!("cannot {verb} address {:#x}", f.addr))
            }
            Exit::Budget | Exit::Syscall => (signal::SIGKILL, 0, 0, "internal error".into()),
        };
        let act = self.procs[&t.pid].actions[n as usize - 1];
        let blocked = t.mask & signal::bit(n) != 0;
        if n != signal::SIGKILL && act.handler > 1 && !blocked {
            if host.tracing() {
                host.log(format_args!("[{}] {}: {what} (pc {pc:#x})", t.tid, signal::name(n)));
            }
            if act.flags & signal::SA_RESETHAND != 0 {
                if let Some(p) = self.procs.get_mut(&t.pid) {
                    p.actions[n as usize - 1] = Action::default();
                }
            }
            return self.enter_handler(t, n, Info { code, fields: [addr, 0] }, &act, host);
        }
        let why = format!("{}: {what} (pc {pc:#x}, pid {})", signal::name(n), t.pid);
        host.log(format_args!("{}: {why}", self.procs[&t.pid].exe));
        self.end_process(t.pid, n as u32, why, host);
        false
    }

    // ---- lifecycle ----

    /// The memory of a live process.
    pub(crate) fn memory(&mut self, pid: u32) -> Memory<'_> {
        let space = self.procs[&pid].space;
        let space = self.spaces.get_mut(&space).expect("a live process has memory");
        Memory { space: &mut space.mem, pool: &mut self.pool }
    }

    pub(crate) fn add_space(&mut self, mem: AddressSpace) -> u32 {
        let id = self.new_object();
        self.spaces.insert(id, Space { mem, cache: BlockCache::default(), users: 1 });
        id
    }

    pub(crate) fn share_space(&mut self, id: u32) {
        if let Some(s) = self.spaces.get_mut(&id) {
            s.users += 1;
        }
    }

    fn release_space(&mut self, id: u32) {
        let Some(s) = self.spaces.get_mut(&id) else { return };
        s.users -= 1;
        if s.users == 0 {
            Memory { space: &mut s.mem, pool: &mut self.pool }.clear();
            self.spaces.remove(&id);
            self.close_unmapped();
        }
    }

    /// Drop a reference to an open file, closing it if it was the last.
    pub(crate) fn release_file(&mut self, f: Rc<OpenFile>) {
        let owner = Owner::of(&f);
        let Some(f) = Rc::into_inner(f) else { return };
        if !self.locks.is_empty() {
            self.unlock(owner, None);
        }
        self.closed(&f);
        let bump = |c: &Cell<u64>| c.set(c.get() + 1);
        match f.kind {
            Kind::File(ino) | Kind::Dir(ino, _) => {
                let _ = self.vfs.close(ino);
            }
            Kind::PipeRead(p) => {
                p.readers.set(p.readers.get() - 1);
                bump(&p.changes);
                self.wake(Chan::Pipe(p.id));
            }
            Kind::PipeWrite(p) => {
                p.writers.set(p.writers.get() - 1);
                bump(&p.changes);
                self.wake(Chan::Pipe(p.id));
            }
            Kind::Socket(s) => {
                s.stop_reading();
                s.stop_writing();
                self.wake(Chan::Pipe(s.rx.id));
                self.wake(Chan::Pipe(s.tx.id));
            }
            Kind::Watcher(w) => {
                drop(w);
                self.has_watchers();
            }
            Kind::Terminal(t) => {
                t.slaves.set(t.slaves.get() - 1);
                bump(&t.changes);
                self.wake(Chan::Tty(t.id));
            }
            Kind::Master(t) => {
                t.masters.set(t.masters.get() - 1);
                bump(&t.changes);
                if t.masters.get() == 0 {
                    self.terminals.remove(&t.id);
                    self.signal_group(t.foreground.get(), signal::SIGHUP, Info::default());
                    self.signal_group(t.session.get(), signal::SIGHUP, Info::default());
                }
                self.wake(Chan::Tty(t.id));
            }
            _ => {}
        }
    }

    /// Take a file out of a process. As on Linux, closing any descriptor of a file
    /// drops the process's record locks on it.
    pub(crate) fn close_for(&mut self, pid: u32, f: Rc<OpenFile>) {
        if let (Kind::File(ino), false) = (&f.kind, self.locks.is_empty()) {
            self.unlock(Owner::Process(pid), Some(*ino));
        }
        self.release_file(f);
    }

    pub(crate) fn new_pipe(&mut self) -> Rc<Pipe> {
        Rc::new(Pipe { id: self.new_object(), ..Default::default() })
    }

    pub(crate) fn new_terminal(&mut self) -> Rc<Terminal> {
        let id = (1..).find(|i| !self.terminals.contains_key(i)).unwrap_or(1);
        let t = Rc::new(Terminal { id, master: Some(RefCell::default()), ..Default::default() });
        self.terminals.insert(id, t.clone());
        t
    }

    /// End one thread. The process ends with its last one.
    pub(crate) fn end_thread(&mut self, t: &Thread, status: u32, host: &mut dyn Host) {
        self.clear_tid(t);
        let Some(p) = self.procs.get_mut(&t.pid) else { return };
        p.threads -= 1;
        if p.threads == 0 {
            self.end_process(t.pid, status, String::new(), host);
        }
    }

    /// Tell threads waiting to join this one.
    fn clear_tid(&mut self, t: &Thread) {
        if t.clear_tid != 0 {
            let space = self.procs[&t.pid].space;
            let mut mem = self.memory(t.pid);
            let _ = mem.write_u32(t.clear_tid, 0);
            if let Some(key) = mem.space.word_key(t.clear_tid) {
                self.wake_word(space, key, 1, u32::MAX);
            }
        }
    }

    /// End a process: `status` is in the form `wait4` reports.
    pub(crate) fn end_process(&mut self, pid: u32, status: u32, why: String, _host: &mut dyn Host) {
        self.threads.retain(|_, t| t.pid != pid);
        let Some(p) = self.procs.get_mut(&pid) else { return };
        p.status = Some(status);
        p.stopped = None;
        p.news = None;
        p.threads = 0;
        let (parent, space, sid, exit_signal) = (p.ppid, p.space, p.sid, p.exit_signal);
        let files = p.files.drain(false);
        let terminal = p.terminal.take();
        p.alarm = None;
        self.unlock(Owner::Process(pid), None);
        files.into_iter().for_each(|f| self.release_file(f));
        self.release_space(space);
        self.wake(Chan::Vfork(pid));

        // A session leader's end hangs up its terminal.
        if let Some(t) = terminal.filter(|t| sid == pid && t.session.get() == sid) {
            self.signal_group(t.foreground.get(), signal::SIGHUP, Info::default());
            t.session.set(0);
            t.foreground.set(0);
            for p in self.procs.values_mut().filter(|p| p.sid == sid) {
                p.terminal = None;
            }
        }
        // Orphans have no parent to collect them, so they vanish when they end.
        let children: Vec<u32> = self.procs.iter().filter(|(_, c)| c.ppid == pid).map(|(id, _)| *id).collect();
        for c in children {
            if let Some(child) = self.procs.get_mut(&c) {
                child.ppid = 0;
                if child.status.is_some() {
                    self.procs.remove(&c);
                }
            }
        }
        if pid == self.init {
            self.finished = Some((status, why));
            return;
        }
        if self.hosted.contains_key(&pid) {
            self.ended.push_back(Ended { pid, status, why });
        }
        let collected = match self.procs.get(&parent) {
            None => false,
            Some(p) if p.status.is_some() => false,
            Some(p) => {
                let act = p.actions[signal::SIGCHLD as usize - 1];
                !(exit_signal == signal::SIGCHLD && (act.handler == 1 || act.flags & signal::SA_NOCLDWAIT != 0))
            }
        };
        if !collected {
            self.procs.remove(&pid);
        }
        if exit_signal != 0 {
            let (code, value) = if status & 0x7f == 0 { (1, status >> 8) } else { (2, status & 0x7f) };
            let mut info = Info::from_process(code, pid, UID);
            info.fields[1] = value as u64;
            self.signal_process(parent, exit_signal, info);
        }
        self.wake(Chan::Child(parent));
    }

    // ---- programs ----

    /// Read a program from the file system into a new address space.
    pub(crate) fn load_image(
        &mut self,
        cwd: &str,
        name: &str,
        mut argv: Vec<Vec<u8>>,
        env: &[Vec<u8>],
        host: &mut dyn Host,
    ) -> Result<Image, LoadError> {
        // Programs see names as they were given; we open the real path.
        let mut name = name.to_string();
        let mut exe = self.program_path(cwd, &name).map_err(LoadError::Memory)?;
        let mut ino = self.program(&exe)?;
        let mut file = self.read_part(ino, 0, 256)?;
        // `#!` scripts name their interpreter, which may be a script again.
        for depth in 0.. {
            if !file.starts_with(b"#!") {
                break;
            }
            if depth == 4 {
                return Err(LoadError::Memory(Errno::Loop));
            }
            let line = file[2..].split(|b| *b == b'\n').next().unwrap_or(&[]).trim_ascii();
            let cut = line.iter().position(|b| b.is_ascii_whitespace()).unwrap_or(line.len());
            let (interp, arg) = (&line[..cut], line[cut..].trim_ascii());
            let interp = String::from_utf8(interp.to_vec()).map_err(|_| LoadError::NotElf)?;
            if interp.is_empty() {
                return Err(LoadError::NotElf);
            }
            let mut new = vec![interp.clone().into_bytes()];
            if !arg.is_empty() {
                new.push(arg.to_vec());
            }
            new.push(name.into_bytes());
            new.extend(argv.into_iter().skip(1));
            exe = self.program_path(cwd, &interp).map_err(LoadError::Memory)?;
            (argv, name) = (new, interp);
            ino = self.program(&exe)?;
            file = self.read_part(ino, 0, 256)?;
        }

        let mut space = AddressSpace::default();
        let mut build = |s: &mut System| -> Result<Image, LoadError> {
            let l = s.load_elf(ino, &mut space, elf::PIE_BASE)?;
            let (mut entry, mut base) = (l.entry, 0);
            if let Some(p) = &l.interp {
                let p = s.program_path("/", p).map_err(LoadError::Memory)?;
                let ino = s.program(&p)?;
                entry = s.load_elf(ino, &mut space, elf::INTERP_BASE)?.entry;
                base = elf::INTERP_BASE;
            }
            let mut mem = Memory { space: &mut space, pool: &mut s.pool };
            let mut random = [0; 16];
            host.random(&mut random);
            let sp = (|| {
                mem.map(STACK_TOP - STACK_SIZE, STACK_SIZE, Prot::RW, MapKind::Private)?;
                mem.map(TRAMPOLINE, PAGE, Prot(Prot::READ.0 | Prot::EXEC.0), MapKind::Private)?;
                // mov x8, #139; svc #0
                mem.initialize(TRAMPOLINE, &[0x68, 0x11, 0x80, 0xd2, 0x01, 0, 0, 0xd4])?;
                build_stack(&mut mem, &l, base, &name, &argv, env, random)
            })()
            .map_err(LoadError::Memory)?;
            Ok(Image { space: AddressSpace::default(), exe: exe.clone(), argv: argv.clone(), entry, sp, brk: l.end })
        };
        match build(self) {
            Ok(image) => Ok(Image { space, ..image }),
            Err(e) => {
                Memory { space: &mut space, pool: &mut self.pool }.clear();
                self.close_unmapped();
                Err(e)
            }
        }
    }

    fn program_path(&self, cwd: &str, name: &str) -> SysResult<String> {
        self.vfs.realpath(&path::normalize(cwd, name))
    }

    /// Find a program file that may be run.
    fn program(&mut self, at: &str) -> Result<Ino, LoadError> {
        let m = self.vfs.stat(at).map_err(LoadError::Memory)?;
        if m.file_type != FileType::File || m.mode & 0o111 == 0 {
            return Err(LoadError::Memory(Errno::Acces));
        }
        Ok(m.ino)
    }

    fn read_part(&mut self, ino: Ino, at: u64, len: u64) -> Result<Vec<u8>, LoadError> {
        let bad = LoadError::Memory;
        if self.want(self.vfs.missing_for_read(ino, at, len)).map_err(bad)? {
            return Err(LoadError::NotLoaded);
        }
        let mut data = vec![0; self.vfs.size(ino).map_err(bad)?.saturating_sub(at).min(len) as usize];
        let n = self.vfs.read_at(ino, at, &mut data).map_err(bad)?;
        data.truncate(n);
        Ok(data)
    }

    fn load_elf(&mut self, ino: Ino, space: &mut AddressSpace, base: u64) -> Result<elf::Loaded, LoadError> {
        let file = self.keep_open(ino).map_err(LoadError::Memory)?;
        let (vfs, mut missing) = (&self.vfs, Vec::new());
        let mut read = |at: u64, len: u64| {
            missing.extend(vfs.missing_for_read(ino, at, len));
            if !missing.is_empty() {
                return Err(LoadError::NotLoaded);
            }
            let size = vfs.size(ino).map_err(LoadError::Memory)?;
            let mut data = vec![0; size.saturating_sub(at).min(len) as usize];
            vfs.read_at(ino, at, &mut data).map_err(LoadError::Memory)?;
            Ok(data)
        };
        let mut mem = Memory { space, pool: &mut self.pool };
        let r = elf::load(&mut read, Some(&file), &mut mem, base);
        self.want(missing).map_err(LoadError::Memory)?;
        r
    }

    /// Replace what a process runs. Its old memory is released.
    pub(crate) fn become_image(&mut self, p: &mut Process, t: &mut Thread, image: Image) {
        self.release_space(p.space);
        p.space = self.add_space(image.space);
        p.exe = image.exe;
        p.argv = image.argv.iter().map(|a| String::from_utf8_lossy(a).into_owned()).collect();
        (p.brk_start, p.brk) = (image.brk, image.brk);
        let executed = t.cpu.executed;
        t.cpu = Cpu::default();
        t.cpu.executed = executed;
        t.cpu.s.pc = image.entry;
        t.cpu.s.sp = image.sp;
        t.alt = AltStack::default();
        t.name = p.exe.rsplit('/').next().unwrap_or("").bytes().take(15).collect();
        t.clear_tid = 0;
    }
}

pub(crate) struct Image {
    space: AddressSpace,
    exe: String,
    argv: Vec<Vec<u8>>,
    entry: u64,
    sp: u64,
    brk: u64,
}
impl Image {
    /// Free an image that is not going to be used.
    pub fn discard(mut self, pool: &mut FramePool) {
        Memory { space: &mut self.space, pool }.clear();
    }
}

impl Process {
    /// Settle what a new signal means for the process as a whole. Returns whether
    /// it must be delivered.
    fn accept(&mut self, n: u8) -> bool {
        if n == signal::SIGCONT {
            self.pending.remove(signal::STOPS);
        } else if signal::STOPS & signal::bit(n) != 0 {
            self.pending.remove(signal::bit(signal::SIGCONT));
        }
        // Stopping signals from a terminal mean nothing to an orphaned group; the
        // same goes for a first program that nobody could ever continue.
        if signal::default_of(n) == Default_::Stop && n != signal::SIGSTOP && self.ppid == 0 {
            return self.actions[n as usize - 1].handler > 1;
        }
        true
    }

    /// The process state shared with a `fork` child.
    pub fn fork(&self, ppid: u32, pgid: u32, space: u32, exit_signal: u8) -> Process {
        Process {
            ppid,
            pgid,
            sid: self.sid,
            space,
            files: self.files.clone(),
            max_files: self.max_files,
            cwd: self.cwd.clone(),
            umask: self.umask,
            exe: self.exe.clone(),
            argv: self.argv.clone(),
            brk_start: self.brk_start,
            brk: self.brk,
            actions: self.actions,
            pending: Pending::default(),
            terminal: self.terminal.clone(),
            stopped: None,
            news: None,
            status: None,
            threads: 1,
            exit_signal,
            executed: false,
            cpu_ns: 0,
            children_ns: 0,
            alarm: None,
            started: 0,
        }
    }
}

impl Thread {
    pub fn new(tid: u32, pid: u32) -> Thread {
        Thread {
            tid,
            pid,
            cpu: Cpu::default(),
            state: State::Ready,
            mask: 0,
            saved_mask: None,
            alt: AltStack::default(),
            pending: Pending::default(),
            deadline: None,
            save_point: None,
            progress: 0,
            repeating: false,
            clear_tid: 0,
            name: Vec::new(),
            vfork: None,
        }
    }
    fn is_waiting(&self) -> bool {
        matches!(self.state, State::Blocked(_) | State::Futex(..))
    }
}

/// Write arguments, environment and the auxiliary vector. Returns the stack pointer.
fn build_stack(
    mem: &mut Memory,
    l: &elf::Loaded,
    base: u64,
    exe: &str,
    argv: &[Vec<u8>],
    env: &[Vec<u8>],
    random: [u8; 16],
) -> SysResult<u64> {
    let mut at = STACK_TOP - 16;
    let floor = STACK_TOP - STACK_SIZE / 4;
    let mut put = |mem: &mut Memory, s: &[u8]| -> SysResult<u64> {
        at = at.checked_sub(s.len() as u64 + 1).filter(|a| *a >= floor).ok_or(Errno::Toobig)?;
        mem.write_bytes(at, s)?;
        Ok(at)
    };
    let execfn = put(mem, exe.as_bytes())?;
    let platform = put(mem, b"aarch64")?;
    let random = put(mem, &random)?;
    // Arguments, then environment, each string right after the one before it, as
    // on Linux: programs that change their title write over them as one block.
    let strings: Vec<u8> = argv.iter().chain(env).flat_map(|s| s.iter().chain(&[0])).copied().collect();
    let mut next = put(mem, &strings)?;
    let mut words = vec![argv.len() as u64];
    for list in [argv, env] {
        for s in list {
            words.push(next);
            next += s.len() as u64 + 1;
        }
        words.push(0);
    }
    const HWCAP_FP_ASIMD: u64 = 3;
    let uid = UID as u64;
    for (key, value) in [
        (3, l.phdr),
        (4, 56),
        (5, l.phnum),
        (6, PAGE),
        (7, base),
        (8, 0),
        (9, l.entry),
        (11, uid),
        (12, uid),
        (13, uid),
        (14, uid),
        (15, platform),
        (16, HWCAP_FP_ASIMD),
        (17, 100), // AT_CLKTCK
        (23, 0),   // AT_SECURE
        (25, random),
        (31, execfn),
        (0, 0),
    ] {
        words.extend([key, value]);
    }
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let sp = at.checked_sub(bytes.len() as u64).filter(|a| *a >= floor).ok_or(Errno::Toobig)? & !15;
    mem.write_bytes(sp, &bytes)?;
    Ok(sp)
}
