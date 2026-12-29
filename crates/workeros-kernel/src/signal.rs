//! Signals: actions, pending sets, and the frame a handler runs on.

use crate::errno::SysResult;
use crate::mm::Memory;
use workeros_cpu::CpuState;

pub const SIGHUP: u8 = 1;
pub const SIGILL: u8 = 4;
pub const SIGTRAP: u8 = 5;
pub const SIGKILL: u8 = 9;
pub const SIGSEGV: u8 = 11;
pub const SIGPIPE: u8 = 13;
pub const SIGALRM: u8 = 14;
pub const SIGCHLD: u8 = 17;
pub const SIGCONT: u8 = 18;
pub const SIGSTOP: u8 = 19;
pub const SIGTTIN: u8 = 21;
pub const SIGTTOU: u8 = 22;
pub const SIGWINCH: u8 = 28;

pub const SA_NOCLDSTOP: u64 = 1;
pub const SA_NOCLDWAIT: u64 = 2;
const SA_RESTORER: u64 = 0x0400_0000;
const SA_ONSTACK: u64 = 0x0800_0000;
pub const SA_RESTART: u64 = 0x1000_0000;
const SA_NODEFER: u64 = 0x4000_0000;
pub const SA_RESETHAND: u64 = 0x8000_0000;

/// The bit for a signal in a mask.
pub fn bit(n: u8) -> u64 {
    1 << (n - 1)
}
/// SIGKILL and SIGSTOP can be neither blocked nor handled.
pub const UNBLOCKABLE: u64 = 1 << (SIGKILL - 1) | 1 << (SIGSTOP - 1);
pub const STOPS: u64 = 1 << (SIGSTOP - 1) | 1 << 19 | 1 << (SIGTTIN - 1) | 1 << (SIGTTOU - 1);

pub fn name(n: u8) -> String {
    const NAMES: [&str; 31] = [
        "SIGHUP", "SIGINT", "SIGQUIT", "SIGILL", "SIGTRAP", "SIGABRT", "SIGBUS", "SIGFPE", "SIGKILL", "SIGUSR1",
        "SIGSEGV", "SIGUSR2", "SIGPIPE", "SIGALRM", "SIGTERM", "SIGSTKFLT", "SIGCHLD", "SIGCONT", "SIGSTOP", "SIGTSTP",
        "SIGTTIN", "SIGTTOU", "SIGURG", "SIGXCPU", "SIGXFSZ", "SIGVTALRM", "SIGPROF", "SIGWINCH", "SIGIO", "SIGPWR",
        "SIGSYS",
    ];
    (n as usize).checked_sub(1).and_then(|i| NAMES.get(i)).map_or(format!("signal {n}"), |s| s.to_string())
}

/// `struct sigaction` as the kernel sees it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Action {
    /// 0 default, 1 ignore, otherwise the handler's address.
    pub handler: u64,
    pub flags: u64,
    pub restorer: u64,
    pub mask: u64,
}
impl Action {
    pub fn from_bytes(b: &[u8]) -> Self {
        let w = |i: usize| u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap());
        Action { handler: w(0), flags: w(1), restorer: w(2), mask: w(3) }
    }
    pub fn to_bytes(self) -> Vec<u8> {
        [self.handler, self.flags, self.restorer, self.mask].iter().flat_map(|w| w.to_le_bytes()).collect()
    }
}

/// What a signal does when the program has not chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Default_ {
    Terminate,
    Ignore,
    Stop,
}
pub fn default_of(n: u8) -> Default_ {
    match n {
        SIGCHLD | SIGCONT | 23 | SIGWINCH => Default_::Ignore,
        SIGSTOP | 20 | SIGTTIN | SIGTTOU => Default_::Stop,
        _ => Default_::Terminate,
    }
}

/// `siginfo_t` fields that vary.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Info {
    pub code: i32,
    /// The words after `si_code`: sender and status, or the fault address.
    pub fields: [u64; 2],
}
impl Info {
    /// Sent with `kill` or `tgkill`.
    pub fn from_process(code: i32, pid: u32, uid: u32) -> Self {
        Info { code, fields: [pid as u64 | (uid as u64) << 32, 0] }
    }
    pub fn to_bytes(self, n: u8) -> [u8; 128] {
        let mut b = [0; 128];
        b[..4].copy_from_slice(&(n as u32).to_le_bytes());
        b[8..12].copy_from_slice(&self.code.to_le_bytes());
        b[16..24].copy_from_slice(&self.fields[0].to_le_bytes());
        b[24..32].copy_from_slice(&self.fields[1].to_le_bytes());
        b
    }
}

/// Signals waiting for delivery. Each number is queued at most once.
#[derive(Debug, Clone, Default)]
pub struct Pending {
    pub set: u64,
    info: std::collections::BTreeMap<u8, Info>,
}
impl Pending {
    pub fn add(&mut self, n: u8, info: Info) {
        if self.set & bit(n) == 0 {
            self.set |= bit(n);
            self.info.insert(n, info);
        }
    }
    pub fn remove(&mut self, mask: u64) {
        self.set &= !mask;
        self.info.retain(|n, _| mask & bit(*n) == 0);
    }
    pub fn take(&mut self, n: u8) -> Info {
        self.set &= !bit(n);
        self.info.remove(&n).unwrap_or_default()
    }
}

/// `stack_t`
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AltStack {
    pub sp: u64,
    pub size: u64,
}
impl AltStack {
    pub fn contains(&self, sp: u64) -> bool {
        self.size != 0 && sp > self.sp && sp - self.sp <= self.size
    }
    pub fn to_bytes(self, sp: u64) -> Vec<u8> {
        const ONSTACK: u64 = 1;
        const DISABLE: u64 = 2;
        let flags = if self.size == 0 { DISABLE } else { self.contains(sp) as u64 * ONSTACK };
        [self.sp, flags, self.size].iter().flat_map(|w| w.to_le_bytes()).collect()
    }
}

// Offsets in the frame: siginfo (128 bytes), then ucontext.
const UC: usize = 128;
const UC_STACK: usize = UC + 16;
const UC_MASK: usize = UC + 40;
const MCONTEXT: usize = UC + 176;
const REGS: usize = MCONTEXT + 8;
const RESERVED: usize = MCONTEXT + 288;
const FRAME: usize = RESERVED + 4096;
const FPSIMD_MAGIC: u32 = 0x4650_8001;
const FPSIMD_SIZE: u32 = 528;

#[allow(clippy::too_many_arguments)]
/// Build the frame and point the CPU at the handler.
pub fn enter(
    s: &mut CpuState,
    mem: &mut Memory,
    n: u8,
    info: Info,
    act: &Action,
    alt: &AltStack,
    old_mask: u64,
    trampoline: u64,
) -> SysResult<()> {
    let base = if act.flags & SA_ONSTACK != 0 && alt.size != 0 && !alt.contains(s.sp) { alt.sp + alt.size } else { s.sp };
    // A frame record sits above the signal frame, so that debuggers can unwind.
    let record = (base & !15).wrapping_sub(16);
    let sp = record.wrapping_sub(FRAME as u64) & !15;
    mem.write_bytes(record, &[s.x[29].to_le_bytes(), s.pc.to_le_bytes()].concat())?;

    let mut f = vec![0u8; FRAME];
    let mut put = |at: usize, b: &[u8]| f[at..at + b.len()].copy_from_slice(b);
    put(0, &info.to_bytes(n));
    put(UC_STACK, &alt.to_bytes(s.sp));
    put(UC_MASK, &old_mask.to_le_bytes());
    if matches!(n, SIGSEGV | 7) {
        put(MCONTEXT, &info.fields[0].to_le_bytes());
    }
    let regs = s.x.iter().chain([&s.sp, &s.pc]);
    for (i, r) in regs.enumerate() {
        put(REGS + i * 8, &r.to_le_bytes());
    }
    put(REGS + 33 * 8, &(s.nzcv as u64).to_le_bytes());
    for (i, w) in [FPSIMD_MAGIC, FPSIMD_SIZE, s.fpsr, s.fpcr].into_iter().enumerate() {
        put(RESERVED + i * 4, &w.to_le_bytes());
    }
    for (i, v) in s.v.iter().enumerate() {
        put(RESERVED + 16 + i * 16, &v.to_le_bytes());
    }
    mem.write_bytes(sp, &f)?;

    s.x[0] = n as u64;
    s.x[1] = sp;
    s.x[2] = sp + UC as u64;
    s.x[29] = record;
    s.x[30] = if act.flags & SA_RESTORER != 0 { act.restorer } else { trampoline };
    s.sp = sp;
    s.pc = act.handler;
    Ok(())
}

/// The mask while a handler runs.
pub fn mask_during(old: u64, n: u8, act: &Action) -> u64 {
    let own = if act.flags & SA_NODEFER != 0 { 0 } else { bit(n) };
    (old | act.mask | own) & !UNBLOCKABLE
}

/// `rt_sigreturn`: restore the registers from the frame. Returns the old mask.
pub fn leave(s: &mut CpuState, mem: &mut Memory) -> SysResult<u64> {
    let f = mem.read_bytes(s.sp, FRAME)?;
    let word = |at: usize| u64::from_le_bytes(f[at..at + 8].try_into().unwrap());
    let half = |at: usize| u32::from_le_bytes(f[at..at + 4].try_into().unwrap());
    for (i, x) in s.x.iter_mut().enumerate() {
        *x = word(REGS + i * 8);
    }
    s.sp = word(REGS + 31 * 8);
    s.pc = word(REGS + 32 * 8);
    s.nzcv = word(REGS + 33 * 8) as u32 & 0xf000_0000;
    if half(RESERVED) == FPSIMD_MAGIC {
        s.fpsr = half(RESERVED + 8);
        s.fpcr = half(RESERVED + 12);
        for i in 0..32 {
            s.v[i] = u128::from_le_bytes(f[RESERVED + 16 + i * 16..][..16].try_into().unwrap());
        }
    }
    Ok(word(UC_MASK) & !UNBLOCKABLE)
}
