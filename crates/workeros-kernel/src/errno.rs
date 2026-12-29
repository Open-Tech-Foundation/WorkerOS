//! Error numbers, using the Linux arm64 values that guest programs expect.
//!
//! Only the errors the kernel returns are listed. Add more as syscalls grow.

/// A kernel error. `Success` is 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum Errno {
    /// No error occurred.
    Success = 0,
    /// Address already in use — a `net_listen` on a port another process holds
    ///.
    Addrinuse = 98,
    /// Resource temporarily unavailable — e.g. a spawn refused by the
    /// process-count cap (POSIX `fork` under `RLIMIT_NPROC`).
    Again = 11,
    /// Bad file descriptor.
    Badf = 9,
    /// Connection refused — a `net_connect` to a port with no live listener
    ///.
    Connrefused = 111,
    /// File exists.
    Exist = 17,
    /// Invalid argument.
    Inval = 22,
    /// Is a directory.
    Isdir = 21,
    /// Too many levels of symbolic links (ELOOP) — symlink resolution exceeded
    /// the depth cap or formed a cycle.
    Loop = 40,
    /// Too many open files (`EMFILE`) — the per-process fd cap.
    Mfile = 24,
    /// Filename too long.
    Nametoolong = 36,
    /// Broken pipe (`EPIPE`) — a write to a pipe whose last read end is closed.
    /// The host applies the POSIX default disposition (SIGPIPE → kill) unless the
    /// process catches SIGPIPE.
    Pipe = 32,
    /// No such file or directory.
    Noent = 2,
    /// No space left on device — the VFS byte or inode quota is exhausted.
    Nospc = 28,
    /// Not a directory or a symbolic link to a directory.
    Notdir = 20,
    /// Directory not empty.
    Notempty = 39,
    /// Not supported.
    Notsup = 95,
    /// Invalid seek.
    Spipe = 29,
    /// No such process.
    Srch = 3,
    /// Not an executable this kernel can run.
    Noexec = 8,
    /// Out of memory.
    Nomem = 12,
    /// Permission denied.
    Acces = 13,
    /// Bad address: a syscall pointer the program cannot access.
    Fault = 14,
    /// The object does not support this operation.
    Nodev = 19,
    /// Not a terminal, or an unsupported `ioctl`.
    Notty = 25,
    /// Syscall not implemented.
    Nosys = 38,
    /// Operation not permitted.
    Perm = 1,
    /// Interrupted by a signal.
    Intr = 4,
    /// Input/output error.
    Io = 5,
    /// No such device.
    Nxio = 6,
    /// Argument list too long.
    Toobig = 7,
    /// No child processes.
    Child = 10,
    /// In use.
    Busy = 16,
    /// Result does not fit.
    Range = 34,
    /// Not a socket.
    Notsock = 88,
    /// Unknown socket option.
    Noprotoopt = 92,
    /// The time limit passed.
    Timedout = 110,
}

impl Errno {
    /// The raw ABI value a guest observes.
    pub fn raw(self) -> u16 {
        self as u16
    }
}

/// Result of a kernel operation that can fail.
pub type SysResult<T> = Result<T, Errno>;

#[cfg(test)]
mod tests {
    use super::*;

    /// Guests see these numbers, so a wrong one is a wrong `errno`. Pin them all.
    #[test]
    fn raw_values_match_linux_arm64() {
        for (e, raw) in [
            (Errno::Success, 0),
            (Errno::Addrinuse, 98),
            (Errno::Again, 11),
            (Errno::Badf, 9),
            (Errno::Connrefused, 111),
            (Errno::Exist, 17),
            (Errno::Inval, 22),
            (Errno::Isdir, 21),
            (Errno::Loop, 40),
            (Errno::Mfile, 24),
            (Errno::Nametoolong, 36),
            (Errno::Noent, 2),
            (Errno::Nospc, 28),
            (Errno::Notdir, 20),
            (Errno::Notempty, 39),
            (Errno::Notsup, 95),
            (Errno::Pipe, 32),
            (Errno::Spipe, 29),
            (Errno::Srch, 3),
            (Errno::Perm, 1),
            (Errno::Intr, 4),
            (Errno::Io, 5),
            (Errno::Nxio, 6),
            (Errno::Toobig, 7),
            (Errno::Child, 10),
            (Errno::Busy, 16),
            (Errno::Range, 34),
            (Errno::Notsock, 88),
            (Errno::Noprotoopt, 92),
            (Errno::Timedout, 110),
            (Errno::Noexec, 8),
            (Errno::Nomem, 12),
            (Errno::Acces, 13),
            (Errno::Fault, 14),
            (Errno::Nodev, 19),
            (Errno::Notty, 25),
            (Errno::Nosys, 38),
        ] {
            assert_eq!(e.raw(), raw, "{e:?} has the wrong value");
        }
    }
}
