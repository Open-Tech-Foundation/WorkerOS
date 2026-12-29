//! Files in `/proc` that programs read. They are made when opened. Listing
//! `/proc` does not show them.

use super::*;
use crate::system::{MMAP_TOP, STACK_SIZE, STACK_TOP, UID};
use std::fmt::Write;

/// Clock ticks in a second, as `AT_CLKTCK` says.
const HZ: u64 = 100;
const TICK: u64 = 1_000_000_000 / HZ;

/// The contents of a file in `/proc`, if there is one at this path.
pub(super) fn text(c: &mut Ctx, path: &str) -> Option<String> {
    let rest = path.strip_prefix("/proc/")?;
    let up = c.host.monotonic();
    let cpu = c.s.procs.values().map(|p| p.cpu_ns).sum::<u64>() / TICK;
    let idle = (up / TICK).saturating_sub(cpu);
    let (total, used) = (c.s.config.max_memory / 1024, c.s.memory_used() / 1024);
    Some(match rest {
        "meminfo" => format!(
            "MemTotal: {total:>15} kB\nMemFree: {free:>16} kB\nMemAvailable: {free:>11} kB\n\
             Buffers: {z:>16} kB\nCached: {z:>17} kB\nSwapTotal: {z:>14} kB\nSwapFree: {z:>15} kB\n",
            free = total - used,
            z = 0,
        ),
        "cpuinfo" => "processor\t: 0\nBogoMIPS\t: 100.00\nFeatures\t: fp asimd\nCPU implementer\t: 0x00\n\
             CPU architecture: 8\nCPU variant\t: 0x0\nCPU part\t: 0x000\nCPU revision\t: 0\n\n"
            .into(),
        "stat" => format!(
            "cpu  {cpu} 0 0 {idle} 0 0 0 0 0 0\ncpu0 {cpu} 0 0 {idle} 0 0 0 0 0 0\nbtime {}\nprocesses {}\n",
            c.host.realtime().saturating_sub(up) / 1_000_000_000,
            c.s.procs.len(),
        ),
        "uptime" => format!("{}.{:02} {}.{:02}\n", up / 1_000_000_000, up / TICK % HZ, idle / HZ, idle % HZ),
        "loadavg" => format!("0.00 0.00 0.00 1/{} {}\n", c.s.threads.len() + 1, c.t.tid),
        "version" => concat!("Linux version 6.1.0-workeros-", env!("CARGO_PKG_VERSION"), " #1\n").into(),
        "mounts" | "self/mounts" => "workeros / tmpfs rw 0 0\n".into(),
        "sys/kernel/osrelease" => concat!("6.1.0-workeros-", env!("CARGO_PKG_VERSION"), "\n").into(),
        _ => {
            let (id, name) = rest.split_once('/')?;
            let pid = if id == "self" { c.t.pid } else { id.parse().ok()? };
            return process(c, pid, name);
        }
    })
}

fn process(c: &mut Ctx, pid: u32, name: &str) -> Option<String> {
    let p = c.s.procs.get(&pid)?;
    let comm: String = p.exe.rsplit('/').next().unwrap_or("").chars().take(15).collect();
    let state = match (p.status, p.stopped) {
        (Some(_), _) => 'Z',
        (_, Some(_)) => 'T',
        _ if pid == c.t.pid => 'R',
        _ => 'S',
    };
    let (mut size, mut resident) = (0, 0);
    let mut maps = String::new();
    if let Some(space) = c.s.spaces.get(&p.space).filter(|_| p.status.is_none()) {
        for (start, end, prot, shared) in space.mem.list() {
            size += end - start;
            let bit = |n: u8, ch: char| if prot.0 & n != 0 { ch } else { '-' };
            let what = match start {
                s if (STACK_TOP - STACK_SIZE..STACK_TOP).contains(&s) => "[stack]",
                s if s >= p.brk_start && s < p.brk => "[heap]",
                s if s >= MMAP_TOP => "[vdso]",
                _ => "",
            };
            let (r, w, x, s) = (bit(1, 'r'), bit(2, 'w'), bit(4, 'x'), if shared { 's' } else { 'p' });
            let _ = writeln!(maps, "{start:x}-{end:x} {r}{w}{x}{s} 00000000 00:00 0 {what}");
        }
        resident = space.mem.resident() as u64;
    }
    let pages = size / crate::mm::PAGE;
    Some(match name {
        "maps" => maps,
        "comm" => format!("{comm}\n"),
        "cmdline" => p.argv.iter().map(|a| format!("{a}\0")).collect(),
        "statm" => format!("{pages} {resident} 0 0 0 {pages} 0\n"),
        "stat" => {
            let (own, children) = (p.cpu_ns / TICK, p.children_ns / TICK);
            format!(
                "{pid} ({comm}) {state} {} {} {} 0 -1 0 0 0 0 0 {own} 0 {children} 0 20 0 {} 0 {} {size} {resident} \
                 18446744073709551615{}\n",
                p.ppid, p.pgid, p.sid, p.threads.max(1), p.started / TICK, " 0".repeat(27),
            )
        }
        "status" => format!(
            "Name:\t{comm}\nState:\t{state}\nTgid:\t{pid}\nPid:\t{pid}\nPPid:\t{}\nUid:\t{UID}\t{UID}\t{UID}\t{UID}\n\
             Gid:\t{UID}\t{UID}\t{UID}\t{UID}\nVmSize:\t{:>8} kB\nVmRSS:\t{:>8} kB\nThreads:\t{}\n",
            p.ppid, size / 1024, resident * 4, p.threads,
        ),
        _ => return None,
    })
}
