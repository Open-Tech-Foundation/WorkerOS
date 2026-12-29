//! Calls made directly, without running guest code.

use super::*;
use crate::file::*;
use crate::host::{Input, Stream};
use crate::hosted::{Command, Ended, Output};
use crate::mm::PAGE;
use crate::system::{Config, Event};

const SVC: u32 = 0xd400_0001;
const CWD: u64 = -100i64 as u64;

#[derive(Default)]
struct TestHost {
    now: std::cell::Cell<u64>,
    out: Vec<u8>,
    input: Vec<u8>,
}
impl Host for TestHost {
    fn realtime(&self) -> u64 {
        1_700_000_000_000_000_000 + self.now.get()
    }
    fn monotonic(&self) -> u64 {
        self.now.set(self.now.get() + 1);
        self.now.get()
    }
    fn random(&mut self, buf: &mut [u8]) {
        buf.fill(4);
    }
    fn output(&mut self, _: Stream, d: &[u8]) {
        self.out.extend_from_slice(d);
    }
    fn input(&mut self, max: usize) -> Input {
        if self.input.is_empty() {
            return Input::Pending;
        }
        let n = max.min(self.input.len());
        Input::Data(self.input.drain(..n).collect())
    }
    fn input_ready(&mut self) -> bool {
        !self.input.is_empty()
    }
}

/// A one-segment static program at 0x400000.
fn program(code: &[u32]) -> Vec<u8> {
    let code: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes()).collect();
    let mut f = vec![0x7f, b'E', b'L', b'F', 2, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    f.extend([2u16, 183].map(u16::to_le_bytes).concat());
    f.extend(1u32.to_le_bytes());
    f.extend([0x40_0078u64, 64, 0].map(u64::to_le_bytes).concat());
    f.extend(0u32.to_le_bytes());
    f.extend([64u16, 56, 1, 0, 0, 0].map(u16::to_le_bytes).concat());
    f.extend([1u32, 5].map(u32::to_le_bytes).concat());
    let size = 0x78 + code.len() as u64;
    f.extend([0, 0x40_0000, 0x40_0000, size, size, PAGE].map(u64::to_le_bytes).concat());
    f.extend(code);
    f
}

struct Rig {
    s: System,
    h: TestHost,
    t: Thread,
}
impl Rig {
    fn new(console: bool) -> Rig {
        let (mut s, mut h) = (System::new(Config { console, ..Default::default() }), TestHost::default());
        s.install("/bin/t", &program(&[SVC; 4]), 0o755).unwrap();
        s.start("/bin/t", &["t", "arg"], &["A=1"], &mut h).unwrap();
        let t = s.threads.remove(&1).unwrap();
        Rig { s, h, t }
    }
    fn call(&mut self, n: u64, a: &[u64]) -> Ret {
        let mut args = [0; 6];
        args[..a.len()].copy_from_slice(a);
        dispatch(&mut Ctx { s: &mut self.s, t: &mut self.t, host: &mut self.h }, n, &args)
    }
    #[track_caller]
    fn ok(&mut self, n: u64, a: &[u64]) -> u64 {
        match self.call(n, a) {
            Ok(v) => v,
            Err(Stop::Error(e)) => panic!("{e:?}"),
            Err(_) => panic!("does not return"),
        }
    }
    #[track_caller]
    fn err(&mut self, n: u64, a: &[u64]) -> Errno {
        match self.call(n, a) {
            Err(Stop::Error(e)) => e,
            Ok(v) => panic!("returned {v:#x}"),
            Err(_) => panic!("does not return"),
        }
    }
    #[track_caller]
    fn waits(&mut self, n: u64, a: &[u64]) {
        assert!(matches!(self.call(n, a), Err(Stop::Wait(_) | Stop::WaitWord(..))));
    }
    fn mem(&mut self) -> Memory<'_> {
        self.s.memory(self.t.pid)
    }
    /// Scratch space on the stack.
    fn buf(&self) -> u64 {
        (self.t.cpu.s.sp - 16384) & !4095
    }
    fn put(&mut self, at: u64, b: &[u8]) {
        self.mem().write_bytes(at, b).unwrap();
    }
    fn get(&mut self, at: u64, n: usize) -> Vec<u8> {
        self.mem().read_bytes(at, n).unwrap()
    }
    fn pipe(&mut self, flags: u32) -> (u64, u64) {
        let b = self.buf() + 4000;
        self.ok(59, &[b, flags as u64]);
        let v = self.mem().read_u64(b).unwrap();
        (v & 0xffff_ffff, v >> 32)
    }
    /// `fork`, continuing as the child when `f` runs.
    fn child(&mut self, f: impl FnOnce(&mut Rig)) -> u64 {
        let pid = self.ok(220, &[17]);
        let child = self.s.threads.remove(&(pid as u32)).unwrap();
        let parent = std::mem::replace(&mut self.t, child);
        self.s.threads.insert(parent.tid, parent);
        f(self);
        let parent = self.s.threads.remove(&1).unwrap();
        let child = std::mem::replace(&mut self.t, parent);
        if self.s.procs.get(&(pid as u32)).is_some_and(|p| p.status.is_none()) {
            self.s.threads.insert(child.tid, child);
        }
        pid
    }
}

#[test]
fn initial_stack_has_arguments_and_auxv() {
    let mut r = Rig::new(false);
    let sp = r.t.cpu.s.sp;
    assert_eq!(sp % 16, 0);
    let word = |r: &mut Rig, i: u64| r.mem().read_u64(sp + i * 8).unwrap();
    assert_eq!(word(&mut r, 0), 2);
    let (arg1, env0) = (word(&mut r, 2), word(&mut r, 4));
    assert_eq!(r.mem().read_cstr(arg1, 9).unwrap(), b"arg");
    assert_eq!((word(&mut r, 3), word(&mut r, 5)), (0, 0));
    assert_eq!(r.mem().read_cstr(env0, 9).unwrap(), b"A=1");
    assert_eq!((word(&mut r, 6), word(&mut r, 7)), (3, 0x40_0040), "AT_PHDR comes first");
}

#[test]
fn crashes_name_the_cause() {
    for (code, sig, text) in [(0xf940_0000u32, 11, "read address 0x0"), (0, 4, "unknown instruction")] {
        let (mut s, mut h) = (System::new(Config::default()), TestHost::default());
        s.install("/bin/t", &program(&[code]), 0o755).unwrap();
        s.start("/bin/t", &["t"], &[], &mut h).unwrap();
        match s.run(&mut h, 10) {
            Event::Killed { signal, why } => {
                assert_eq!(signal, sig);
                assert!(why.contains(text), "{why}");
            }
            e => panic!("{e:?}"),
        }
        assert_eq!(s.memory_used(), 0, "everything is freed");
    }
}

#[test]
fn file_calls_and_their_errors() {
    let mut r = Rig::new(false);
    let b = r.buf();
    r.put(b, b"/f\0data");
    assert_eq!(r.err(56, &[CWD, b, 0]), Errno::Noent);
    assert_eq!(r.ok(56, &[CWD, b, 0x42, 0o666]), 3);
    assert_eq!(r.ok(64, &[3, b + 3, 4]), 4);
    assert_eq!(r.ok(62, &[3, 1, 0]), 1);
    assert_eq!(r.ok(63, &[3, b + 100, 100]), 3);
    assert_eq!(r.get(b + 100, 3), b"ata");
    r.ok(80, &[3, b + 200]);
    assert_eq!(r.get(b + 200 + 48, 8), 4u64.to_le_bytes(), "st_size");
    assert_eq!(r.get(b + 200 + 16, 4), 0o100_644u32.to_le_bytes(), "the umask applies");
    assert_eq!(r.ok(63, &[3, 0x10, 1]), 0, "end of file touches no memory");
    assert_eq!(r.err(64, &[1, 0x10, 1]), Errno::Fault);
    r.ok(57, &[3]);
    assert_eq!(r.err(57, &[3]), Errno::Badf);
    assert_eq!(r.ok(56, &[CWD, b, 0]), 3, "the lowest descriptor is reused");
    assert_eq!(r.err(64, &[3, b, 1]), Errno::Badf, "opened read-only");
    let copy = r.ok(23, &[3]);
    r.ok(62, &[3, 2, 0]);
    assert_eq!(r.ok(62, &[copy, 0, 1]), 2, "dup shares the position");
    assert_eq!(r.err(9999, &[]), Errno::Nosys);
}

#[test]
fn memory_calls_and_their_errors() {
    let mut r = Rig::new(false);
    let heap = r.ok(214, &[0]);
    assert_eq!(r.ok(214, &[heap + 5000]), heap + 5000);
    r.put(heap + 4990, &[1]);
    assert_eq!(r.ok(214, &[heap - PAGE]), heap + 5000, "refused");
    let m = r.ok(222, &[0, 10_000, 3, 0x22, u64::MAX, 0]);
    r.put(m, &[1; 10_000]);
    r.ok(226, &[m, 4096, 1]);
    assert_eq!(r.mem().write_bytes(m, &[1]), Err(Errno::Fault));
    r.ok(215, &[m, 10_000]);
    assert_eq!(r.mem().read_bytes(m, 1), Err(Errno::Fault));
    assert_eq!(r.err(222, &[0, 0, 3, 0x22, 0, 0]), Errno::Inval);
    assert_eq!(r.err(222, &[0, u64::MAX - 8191, 3, 0x22, 0, 0]), Errno::Nomem);
    assert_eq!(r.err(226, &[m, 4096, 1]), Errno::Nomem);
}

#[test]
fn pipes_block_and_report_the_other_end() {
    let mut r = Rig::new(false);
    let b = r.buf();
    let (rd, wr) = r.pipe(0);
    r.waits(63, &[rd, b, 10]);
    r.put(b, b"hello");
    assert_eq!(r.ok(64, &[wr, b, 5]), 5);
    assert_eq!(r.ok(63, &[rd, b + 100, 10]), 5);
    // More than fits: the first part goes in and the call waits.
    let big = r.ok(222, &[0, 100_000, 3, 0x22, 0, 0]);
    r.waits(64, &[wr, big, 100_000]);
    assert_eq!(r.t.progress, PIPE_CAPACITY as u64);
    assert_eq!(r.ok(63, &[rd, big, 70_000]), PIPE_CAPACITY as u64);
    assert_eq!(r.ok(64, &[wr, big, 100_000]), 100_000, "the repeated call finishes");
    r.t.progress = 0;
    r.ok(63, &[rd, big, 70_000]);
    r.ok(57, &[wr]);
    assert_eq!(r.ok(63, &[rd, b, 10]), 0, "end of file");
    let (rd, wr) = r.pipe(O_NONBLOCK);
    assert_eq!(r.err(63, &[rd, b, 10]), Errno::Again);
    r.ok(57, &[rd]);
    assert_eq!(r.err(64, &[wr, b, 1]), Errno::Pipe);
    assert_eq!(r.t.pending.set, 1 << 12, "SIGPIPE");
}

#[test]
fn fork_wait_and_exit_status() {
    let mut r = Rig::new(false);
    let b = r.buf();
    assert_eq!(r.err(260, &[u64::MAX, b, 0, 0]), Errno::Child);
    r.put(b, b"parent");
    let used = r.s.memory_used();
    let pid = r.child(|r| {
        assert_eq!(r.t.cpu.s.x[0], 0);
        assert_eq!(r.get(b, 6), b"parent");
        r.put(b, b"child!");
        assert_eq!(r.ok(173, &[]), 1);
    });
    assert_eq!(r.get(b, 6), b"parent", "memory is separate");
    r.waits(260, &[u64::MAX, b, 0, 0]);
    assert_eq!(r.ok(260, &[u64::MAX, b, 1, 0]), 0, "WNOHANG");
    r.s.end_process(pid as u32, 7 << 8, String::new(), &mut r.h);
    assert_eq!(r.ok(260, &[u64::MAX, b, 0, 0]), pid);
    assert_eq!(r.get(b, 4), [0, 7, 0, 0]);
    assert_eq!(r.err(260, &[u64::MAX, b, 0, 0]), Errno::Child);
    assert!(r.s.memory_used() <= used + PAGE);
}

#[test]
fn poll_and_epoll_see_pipes() {
    let mut r = Rig::new(false);
    let b = r.buf();
    let (rd, wr) = r.pipe(0);
    r.put(b, &(rd | (POLLIN as u64) << 32).to_le_bytes());
    r.waits(73, &[b, 1, 0, 0]);
    let ep = r.ok(20, &[0]);
    let edge = |ev: u32| [(ev as u64).to_le_bytes(), 99u64.to_le_bytes()].concat();
    r.put(b + 64, &edge(POLLIN | 1 << 31));
    r.ok(21, &[ep, 1, rd, b + 64]);
    assert_eq!(r.err(21, &[ep, 1, rd, b + 64]), Errno::Exist);
    assert_eq!(r.ok(22, &[ep, b + 128, 4, 0, 0, 8]), 0);
    r.ok(64, &[wr, b, 1]);
    assert_eq!(r.ok(73, &[b, 1, 0, 0]), 1);
    assert_eq!(r.get(b + 6, 2), [1, 0]);
    assert_eq!(r.ok(22, &[ep, b + 128, 4, u64::MAX, 0, 8]), 1);
    assert_eq!(r.get(b + 136, 8), 99u64.to_le_bytes());
    r.t.deadline = None;
    assert_eq!(r.ok(22, &[ep, b + 128, 4, 0, 0, 8]), 0, "an edge is reported once");
    r.t.deadline = None;
    r.ok(64, &[wr, b, 1]);
    assert_eq!(r.ok(22, &[ep, b + 128, 4, 0, 0, 8]), 1, "until the next one");
    r.ok(57, &[wr]);
    r.ok(73, &[b, 1, 0, 0]);
    assert_eq!(r.get(b + 6, 2), [0x11, 0], "POLLIN and POLLHUP");
}

#[test]
fn pseudoterminals_carry_a_session() {
    let mut r = Rig::new(false);
    let b = r.buf();
    r.put(b, b"/dev/ptmx\0/dev/pts/1\0");
    let master = r.ok(56, &[CWD, b, 2]);
    r.ok(29, &[master, 0x8004_5430, b + 100]);
    assert_eq!(r.get(b + 100, 4), [1, 0, 0, 0]);
    let slave = std::cell::Cell::new(0);
    let pid = r.child(|r| {
        let sid = r.ok(157, &[]);
        slave.set(r.ok(56, &[CWD, b + 10, 2]));
        r.ok(29, &[slave.get(), 0x540f, b + 200]);
        assert_eq!(r.get(b + 200, 4), (sid as u32).to_le_bytes(), "the first terminal opened controls the session");
        r.waits(63, &[slave.get(), b, 10]);
    });
    r.put(b + 300, b"hi\n\x03");
    assert_eq!(r.ok(64, &[master, b + 300, 3]), 3);
    assert_eq!(r.ok(63, &[master, b + 400, 50]), 4);
    assert_eq!(r.get(b + 400, 4), b"hi\r\n", "echo");
    r.ok(64, &[master, b + 303, 1]);
    assert_eq!(r.s.procs[&(pid as u32)].pending.set, 1 << 1, "Ctrl-C is SIGINT");
}

#[test]
fn a_console_program_waits_for_typing() {
    let (mut s, mut h) = (System::new(Config { console: true, ..Default::default() }), TestHost::default());
    // x0..x2 = 0, sp - 64, 64; x8 = read; then write the same back and exit.
    let code = [
        0xd280_0000u32, 0xd101_03e1, 0xd280_0802, 0xd280_07e8, SVC, // read(0, sp - 64, 64)
        0xaa00_03e2, 0xd280_0020, 0xd280_0808, SVC, // write(1, same, n)
        0xd280_0060, 0xd280_0bc8, SVC, // exit_group(3)
    ];
    s.install("/bin/t", &program(&code), 0o755).unwrap();
    s.start("/bin/t", &["t"], &[], &mut h).unwrap();
    assert_eq!(s.run(&mut h, 1000), Event::Idle { until: None });
    h.input = b"ab\x7fc\r".to_vec();
    assert_eq!(s.run(&mut h, 1000), Event::Exited(3));
    assert_eq!(h.out, b"ab\x08 \x08c\r\nac\r\n");
}

/// Copies its input to its output, 64 bytes at a time, and exits with 3.
fn copier() -> Vec<u8> {
    program(&[
        0xd280_0000, 0xd101_03e1, 0xd280_0802, 0xd280_07e8, SVC, // read(0, sp - 64, 64)
        0xb400_00c0, // at the end, go to the last three
        0xaa00_03e2, 0xd280_0020, 0xd280_0808, SVC, // write(1, same, n)
        0x17ff_fff6, // again
        0xd280_0060, 0xd280_0bc8, SVC, // exit_group(3)
    ])
}

fn command(argv: &[&str], terminal: bool) -> Command {
    Command {
        argv: argv.iter().map(|s| s.to_string()).collect(),
        env: vec!["PATH=/x:/bin".into()],
        cwd: "/".into(),
        terminal: terminal.then_some(crate::tty::Winsize { rows: 5, cols: 9 }),
    }
}

#[test]
fn the_host_runs_programs_side_by_side() {
    let (mut s, mut h) = (System::new(Config::default()), TestHost::default());
    s.install("/bin/copy", &copier(), 0o755).unwrap();
    assert!(s.spawn(&command(&["nope"], false), &mut h).is_err());
    let a = s.spawn(&command(&["copy"], false), &mut h).unwrap();
    let b = s.spawn(&command(&["copy"], false), &mut h).unwrap();
    let t = s.spawn(&command(&["copy"], true), &mut h).unwrap();
    assert_eq!(s.run(&mut h, 100_000), Event::Idle { until: None });
    assert_eq!(s.read_output(a, false, 99), Output::Pending);
    assert_eq!(s.write_input(a, b"for a", &mut h), Ok(5));
    assert_eq!(s.write_input(t, b"tty\r", &mut h), Ok(4));
    s.run(&mut h, 100_000);
    assert_eq!(s.read_output(a, false, 3), Output::Data(b"for".to_vec()));
    assert_eq!(s.read_output(a, false, 99), Output::Data(b" a".to_vec()));
    assert_eq!(s.read_output(b, false, 99), Output::Pending);
    assert_eq!(s.read_output(t, false, 99), Output::Data(b"tty\r\ntty\r\n".to_vec()));
    // Backpressure: what does not fit is not taken.
    let big = vec![1; 200_000];
    let n = s.write_input(b, &big, &mut h).unwrap();
    assert_eq!(n, PIPE_CAPACITY);
    s.run(&mut h, 10_000_000);
    assert!(s.write_input(b, &big, &mut h).unwrap() > 0, "both pipes hold some");

    s.close_input(a);
    s.run(&mut h, 100_000);
    assert_eq!(s.take_ended(), Some(Ended { pid: a, status: 3 << 8, why: String::new() }));
    assert_eq!(s.read_output(a, false, 9), Output::End);
    assert!(!s.signal_hosted(a, 9));
    s.write_input(t, b"\x03", &mut h).unwrap();
    assert!(s.signal_hosted(b, 15));
    s.run(&mut h, 100_000);
    let mut ended = [s.take_ended().unwrap(), s.take_ended().unwrap()];
    ended.sort_by_key(|e| e.pid);
    assert_eq!([(ended[0].pid, ended[0].status), (ended[1].pid, ended[1].status)], [(b, 15), (t, 2)]);
    for pid in s.hosted_ids() {
        s.release_hosted(pid);
    }
    assert_eq!(s.memory_used(), 0);
    assert!(s.terminals.is_empty());
}

#[test]
fn contents_are_loaded_when_first_used() {
    // An image with a program and data, without contents.
    let mut full = System::new(Config::default());
    full.install("/bin/copy", &copier(), 0o755).unwrap();
    full.install("/f", b"loaded", 0o644).unwrap();
    let (image, chunks) = full.vfs.layer(&Default::default());
    let data = |h: &Hash| full.vfs.chunk(h).unwrap().to_vec();
    let mut r = Rig::new(false);
    r.s.vfs.apply_layer(&image).unwrap();

    let c = command(&["copy"], false);
    assert_eq!(r.s.spawn(&c, &mut r.h), Err(crate::elf::LoadError::NotLoaded));
    let wanted = r.s.take_wanted();
    assert!(wanted.len() == 1 && chunks.contains(&wanted[0]));
    r.s.vfs.load_chunk(data(&wanted[0]));
    r.s.spawn(&c, &mut r.h).unwrap();

    let b = r.buf();
    r.put(b, b"/f\0");
    let fd = r.ok(56, &[CWD, b, 2]);
    r.waits(63, &[fd, b, 10]);
    let wanted = r.s.take_wanted();
    r.s.loaded(&wanted);
    assert_eq!(r.err(63, &[fd, b, 10]), Errno::Io, "loading failed");
    r.waits(68, &[fd, b, 1, 1]);
    let wanted = r.s.take_wanted();
    r.s.vfs.load_chunk(data(&wanted[0]));
    r.s.loaded(&[]);
    r.put(b, b"O");
    assert_eq!(r.ok(68, &[fd, b, 1, 1]), 1);
    assert_eq!(r.ok(63, &[fd, b, 10]), 6);
    assert_eq!(r.get(b, 6), b"lOaded");
}

#[test]
fn fsync_waits_for_the_host() {
    let mut r = Rig::new(false);
    let b = r.buf();
    r.put(b, b"/f\0");
    let fd = r.ok(56, &[CWD, b, 0x42, 0o600]);
    r.ok(64, &[fd, b, 1]);
    assert_eq!(r.ok(82, &[fd]), 0, "nobody saves");
    r.s.config.saves = true;
    r.t.save_point = None;
    r.waits(82, &[fd]);
    assert!(r.s.take_save_wanted());
    let point = r.s.vfs.generation();
    r.ok(64, &[fd, b, 1]);
    r.s.saved(point);
    assert_eq!(r.ok(82, &[fd]), 0, "later writes do not extend the wait");
}

/// Programs change their title by writing over their arguments as one block.
#[test]
fn arguments_follow_each_other_in_memory() {
    let mut r = Rig::new(false);
    let sp = r.t.cpu.s.sp;
    assert_eq!(r.mem().read_u64(sp).unwrap(), 2);
    let first = r.mem().read_u64(sp + 8).unwrap();
    assert_eq!(r.mem().read_u64(sp + 16).unwrap(), first + 2);
    assert_eq!(r.mem().read_u64(sp + 32).unwrap(), first + 6);
    assert_eq!(r.get(first, 10), b"t\0arg\0A=1\0");
}

#[test]
fn socket_pairs_carry_data_both_ways() {
    let mut r = Rig::new(false);
    let b = r.buf();
    r.ok(199, &[1, 1, 0, b + 4000]);
    let v = r.mem().read_u64(b + 4000).unwrap();
    let (x, y) = (v & 0xffff_ffff, v >> 32);
    r.waits(63, &[x, b, 9]);
    r.put(b, b"ping");
    assert_eq!(r.ok(64, &[x, b, 4]), 4);
    assert_eq!(r.ok(207, &[y, b + 100, 2, 2]), 2, "MSG_PEEK leaves the data");
    assert_eq!(r.ok(63, &[y, b + 100, 9]), 4);
    assert_eq!(r.err(207, &[y, b, 9, 0x40]), Errno::Again);
    r.ok(210, &[x, 1]);
    assert_eq!(r.ok(63, &[y, b, 9]), 0, "end of file after shutdown");
    assert_eq!(r.ok(64, &[y, b, 4]), 4, "the other direction still works");
    r.ok(57, &[y]);
    assert_eq!(r.ok(63, &[x, b, 9]), 4, "sent data survives its sender");
    assert_eq!(r.err(206, &[x, b, 1, 0x4000]), Errno::Pipe);
    assert_eq!(r.err(210, &[1, 0]), Errno::Notsock);
}

#[test]
fn shared_file_mappings_agree_with_the_file() {
    const RDWR_CREATE: u64 = 0x42;
    let mut r = Rig::new(false);
    let b = r.buf();
    r.put(b, b"/tmp/f\0");
    let fd = r.ok(56, &[-100i64 as u64, b, RDWR_CREATE, 0o600]);
    r.ok(46, &[fd, 5000]);
    let at = r.ok(222, &[0, 8192, 3, 1, fd, 0]);
    let again = r.ok(222, &[0, 4096, 1, 1, fd, 0]);
    r.put(at + 10, b"mapped");
    assert_eq!(r.get(again + 10, 6), b"mapped");
    r.ok(67, &[fd, b + 100, 6, 10]);
    assert_eq!(r.get(b + 100, 6), b"mapped", "reads see the mapping");
    r.put(b, b"file");
    r.ok(68, &[fd, b, 4, 4998]);
    assert_eq!(r.get(at + 4998, 4), b"file", "mappings see writes");
    r.put(at + 4100, b"last");
    r.ok(57, &[fd]);
    r.ok(215, &[at, 8192]);
    r.ok(215, &[again, 4096]);
    let ino = r.s.vfs.resolve("/tmp/f").unwrap();
    let mut data = vec![0; 9000];
    assert_eq!(r.s.vfs.read_at(ino, 0, &mut data).unwrap(), 5002);
    assert_eq!(&data[4100..4104], b"last", "written back at the end");
}

#[test]
fn locks_exclude_other_owners() {
    let mut r = Rig::new(false);
    let b = r.buf();
    r.put(b, b"/tmp/l\0");
    let open = |r: &mut Rig| r.ok(56, &[-100i64 as u64, b, 0x42, 0o600]);
    let (x, y) = (open(&mut r), open(&mut r));
    r.ok(32, &[x, 2]);
    assert_eq!(r.err(32, &[y, 1 | 4]), Errno::Again);
    r.waits(32, &[y, 1]);
    r.ok(57, &[x]);
    r.ok(32, &[y, 2]);
    // Record locks: type, whence, start, length.
    let record = |kind: u16, start: u64, len: u64| {
        let mut l = [0; 32];
        l[..2].copy_from_slice(&kind.to_le_bytes());
        l[8..16].copy_from_slice(&start.to_le_bytes());
        l[16..24].copy_from_slice(&len.to_le_bytes());
        l
    };
    let l = b + 200;
    r.put(l, &record(1, 0, 100));
    r.ok(25, &[y, 6, l]);
    r.put(l, &record(2, 40, 10));
    r.ok(25, &[y, 6, l]);
    let owner = r.t.pid;
    r.child(|r| {
        r.put(l, &record(1, 40, 10));
        r.ok(25, &[y, 6, l]);
        r.put(l, &record(0, 45, 20));
        r.ok(25, &[y, 5, l]);
        assert_eq!(r.get(l, 28), [&[1, 0, 0, 0, 0, 0, 0, 0, 50, 0, 0, 0, 0, 0, 0, 0, 50, 0, 0, 0, 0, 0, 0, 0][..], &owner.to_le_bytes()].concat());
        assert_eq!(r.err(25, &[y, 6, l]), Errno::Again);
    });
}

#[test]
fn watchers_and_timers_report() {
    let mut r = Rig::new(false);
    let b = r.buf();
    let w = r.ok(26, &[0x800]);
    r.put(b, b"/tmp\0");
    assert_eq!(r.ok(27, &[w, b, 0xfff]), 1);
    r.put(b, b"/tmp/new\0");
    let fd = r.ok(56, &[-100i64 as u64, b, 0x41, 0o600]);
    r.ok(64, &[fd, b, 4]);
    r.ok(57, &[fd]);
    r.ok(35, &[-100i64 as u64, b, 0]);
    r.s.report_changes();
    let n = r.ok(63, &[w, b, 4096]);
    let data = r.get(b, n as usize);
    let masks: Vec<u32> = data.chunks(32).map(|e| u32::from_le_bytes(e[4..8].try_into().unwrap())).collect();
    assert_eq!(masks, [0x100, 0x200], "a file that is gone has no name left to report");
    assert_eq!(&data[16..20], b"new\0");
    assert_eq!(r.err(63, &[w, b, 4096]), Errno::Again);

    let t = r.ok(85, &[1, 0x800]);
    r.put(b, &[0u64, 10, 0, 100].map(u64::to_le_bytes).concat());
    r.ok(86, &[t, 0, b, 0]);
    assert_eq!(r.err(63, &[t, b, 8]), Errno::Again);
    let due = r.s.next_timer().unwrap();
    r.s.fire_timers(due + 25);
    r.ok(63, &[t, b, 8]);
    assert_eq!(r.mem().read_u64(b).unwrap(), 3);
}

#[test]
fn proc_describes_the_process() {
    let mut r = Rig::new(false);
    let b = r.buf();
    r.put(b, b"/proc/self/maps\0");
    let fd = r.ok(56, &[-100i64 as u64, b, 0, 0]);
    let n = r.ok(63, &[fd, b, 4000]);
    let text = String::from_utf8(r.get(b, n as usize)).unwrap();
    assert!(text.starts_with("400000-401000 r-xp ") && text.contains("[stack]"), "{text}");
    r.put(b, b"/proc/self/nothing\0");
    assert_eq!(r.err(56, &[-100i64 as u64, b, 0, 0]), Errno::Noent);
}

/// SPEC.md §6.1: the documented list and the code must agree.
#[test]
fn documentation_lists_exactly_these_calls() {
    let doc = include_str!("../../../../docs/syscalls.md");
    let listed: Vec<(u64, &str)> = doc
        .lines()
        .filter_map(|l| {
            let mut cells = l.split('|').map(str::trim).skip(1);
            Some((cells.next()?.parse().ok()?, cells.next()?.trim_matches('`')))
        })
        .collect();
    assert_eq!(listed, SYSCALLS);
}
