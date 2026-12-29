# System calls

WorkerOS accepts the Linux arm64 system calls below. Any other call returns
`ENOSYS`. A test checks that this list matches the code.

There is one user, 1000, who is not root.

| No. | Call | Limits |
|---|---|---|
| 17 | `getcwd` | |
| 19 | `eventfd2` | |
| 20 | `epoll_create1` | |
| 21 | `epoll_ctl` | No nested epoll sets and no `EPOLLEXCLUSIVE` |
| 22 | `epoll_pwait` | |
| 23 | `dup` | |
| 24 | `dup3` | |
| 25 | `fcntl` | `F_DUPFD`, `F_DUPFD_CLOEXEC`, `F_GETFD`, `F_SETFD`, `F_GETFL`, `F_SETFL`, `F_GETPIPE_SZ`, and record locks without deadlock detection |
| 26 | `inotify_init1` | |
| 27 | `inotify_add_watch` | No access, open or close-without-writing events |
| 28 | `inotify_rm_watch` | |
| 29 | `ioctl` | Terminals, `FIONREAD`, `FIONBIO`, `FIOCLEX`, `FIONCLEX` |
| 32 | `flock` | |
| 34 | `mkdirat` | |
| 35 | `unlinkat` | |
| 36 | `symlinkat` | |
| 37 | `linkat` | Files only, not symbolic links |
| 38 | `renameat` | |
| 43 | `statfs` | |
| 44 | `fstatfs` | |
| 45 | `truncate` | |
| 46 | `ftruncate` | |
| 47 | `fallocate` | Only to extend a file |
| 48 | `faccessat` | |
| 49 | `chdir` | |
| 50 | `fchdir` | |
| 52 | `fchmod` | |
| 53 | `fchmodat` | |
| 54 | `fchownat` | Only to user 1000 |
| 55 | `fchown` | Only to user 1000 |
| 56 | `openat` | No `O_PATH` or `O_TMPFILE`. Names must be UTF-8 |
| 57 | `close` | |
| 59 | `pipe2` | No `O_DIRECT` |
| 61 | `getdents64` | |
| 62 | `lseek` | No `SEEK_DATA` or `SEEK_HOLE`. Directories can only be rewound |
| 63 | `read` | At most 1 MiB per call |
| 64 | `write` | At most 1 MiB per call |
| 65 | `readv` | At most 1 MiB per call |
| 66 | `writev` | At most 1 MiB per call |
| 67 | `pread64` | At most 1 MiB per call |
| 68 | `pwrite64` | At most 1 MiB per call |
| 69 | `preadv` | At most 1 MiB per call |
| 70 | `pwritev` | At most 1 MiB per call |
| 71 | `sendfile` | At most 1 MiB per call |
| 72 | `pselect6` | The remaining time is not written back |
| 73 | `ppoll` | The remaining time is not written back |
| 78 | `readlinkat` | |
| 79 | `newfstatat` | Access time equals modification time; times are in milliseconds |
| 80 | `fstat` | As above |
| 82 | `fsync` | Waits until the host saved the files. Without a host that saves, it returns at once |
| 83 | `fdatasync` | As `fsync` |
| 85 | `timerfd_create` | |
| 86 | `timerfd_settime` | No `TFD_TIMER_CANCEL_ON_SET` |
| 87 | `timerfd_gettime` | |
| 88 | `utimensat` | Stores the modification time only |
| 90 | `capget` | There are no capabilities |
| 93 | `exit` | |
| 94 | `exit_group` | |
| 95 | `waitid` | No process descriptors (`P_PIDFD`) |
| 96 | `set_tid_address` | |
| 98 | `futex` | Wait, wake and requeue. No priority inheritance |
| 101 | `nanosleep` | |
| 102 | `getitimer` | `ITIMER_REAL` only |
| 103 | `setitimer` | `ITIMER_REAL` only |
| 113 | `clock_gettime` | Thread CPU time is the whole process's |
| 114 | `clock_getres` | |
| 115 | `clock_nanosleep` | |
| 120 | `sched_getscheduler` | Always the normal policy |
| 121 | `sched_getparam` | |
| 123 | `sched_getaffinity` | One CPU until M6 |
| 124 | `sched_yield` | Has no effect: threads take turns by time slice |
| 125 | `sched_get_priority_max` | |
| 126 | `sched_get_priority_min` | |
| 129 | `kill` | Each signal is queued once, including real-time signals |
| 130 | `tkill` | |
| 131 | `tgkill` | |
| 132 | `sigaltstack` | |
| 133 | `rt_sigsuspend` | |
| 134 | `rt_sigaction` | |
| 135 | `rt_sigprocmask` | |
| 136 | `rt_sigpending` | |
| 139 | `rt_sigreturn` | |
| 153 | `times` | All time is reported as user time |
| 154 | `setpgid` | |
| 155 | `getpgid` | |
| 156 | `getsid` | |
| 157 | `setsid` | |
| 160 | `uname` | |
| 165 | `getrusage` | CPU time only, all as user time |
| 166 | `umask` | |
| 167 | `prctl` | Thread names only |
| 169 | `gettimeofday` | |
| 172 | `getpid` | |
| 173 | `getppid` | |
| 174 | `getuid` | Always 1000 |
| 175 | `geteuid` | Always 1000 |
| 176 | `getgid` | Always 1000 |
| 177 | `getegid` | Always 1000 |
| 178 | `gettid` | |
| 179 | `sysinfo` | No load averages |
| 199 | `socketpair` | Unix stream sockets only |
| 204 | `getsockname` | |
| 205 | `getpeername` | |
| 206 | `sendto` | |
| 207 | `recvfrom` | No `MSG_WAITALL` |
| 209 | `getsockopt` | `SOL_SOCKET` basics |
| 210 | `shutdown` | |
| 211 | `sendmsg` | Cannot pass descriptors until M5 |
| 212 | `recvmsg` | As `sendmsg` |
| 214 | `brk` | |
| 215 | `munmap` | |
| 216 | `mremap` | No `MREMAP_DONTUNMAP` |
| 220 | `clone` | The flags used by `fork`, `vfork`, `posix_spawn` and threads |
| 221 | `execve` | |
| 222 | `mmap` | Reading past the end of a mapped file gives zeros, not `SIGBUS` |
| 223 | `fadvise64` | Accepted and ignored |
| 226 | `mprotect` | |
| 227 | `msync` | Writes back every shared mapping |
| 233 | `madvise` | `MADV_DONTNEED`, `MADV_FREE`, `MADV_DONTFORK`, `MADV_DOFORK`, and access hints, which are ignored |
| 260 | `wait4` | |
| 261 | `prlimit64` | Only the number of open files can be changed |
| 276 | `renameat2` | `RENAME_NOREPLACE` only |
| 278 | `getrandom` | At most 1 MiB per call |
| 279 | `memfd_create` | No sealing |
| 285 | `copy_file_range` | At most 1 MiB per call |
| 291 | `statx` | As `newfstatat` |
| 436 | `close_range` | No `CLOSE_RANGE_UNSHARE` |
| 439 | `faccessat2` | |

## Files in `/proc`

`meminfo`, `cpuinfo`, `stat`, `uptime`, `loadavg`, `version`, `mounts`,
`sys/kernel/osrelease`, and for each process `maps`, `stat`, `statm`, `status`,
`comm` and `cmdline`. `self` also has `exe`, `cwd` and `fd`. Listing `/proc` does
not show them.

## Differences worth knowing

- Programs and libraries are read from their file when a page is first used, and
  processes share those pages. Changing a program file while it runs is allowed,
  and can break the running program.

- A `fork` child shares memory copy-on-write. When memory runs out, the program
  that asks for more is stopped, as with Linux's out-of-memory handling.
- When a program ends, its children lose their parent and are cleaned up by the
  kernel. The system ends with its first program.
- The first program cannot be suspended from the terminal, because nothing could
  resume it.
