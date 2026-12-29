# System calls

WorkerOS accepts the Linux arm64 system calls below. Any other call returns
`ENOSYS`. A test checks that this list matches the code.

| No. | Call | Limits |
|---|---|---|
| 29 | `ioctl` | Always `ENOTTY`: there are no terminals until M2 |
| 56 | `openat` | No `O_PATH` or `O_TMPFILE`. The mode is ignored |
| 57 | `close` | |
| 62 | `lseek` | No `SEEK_DATA` or `SEEK_HOLE` |
| 63 | `read` | At most 1 MiB per call |
| 64 | `write` | At most 1 MiB per call |
| 66 | `writev` | At most 1 MiB per call |
| 73 | `ppoll` | Returns `ENOSYS` when it would have to wait for a time limit |
| 79 | `newfstatat` | Permission bits are fixed; access time equals modification time |
| 80 | `fstat` | As above |
| 93 | `exit` | |
| 94 | `exit_group` | |
| 96 | `set_tid_address` | The address is not used until threads exist |
| 113 | `clock_gettime` | CPU-time clocks report time since the program started |
| 129 | `kill` | Only to itself. `ENOSYS` if the program handles the signal |
| 130 | `tkill` | As `kill` |
| 131 | `tgkill` | As `kill` |
| 132 | `sigaltstack` | Stored, but no signal is delivered until M2 |
| 134 | `rt_sigaction` | Stored, but no handler runs until M2 |
| 135 | `rt_sigprocmask` | Stored, but no signal is delivered until M2 |
| 160 | `uname` | |
| 172 | `getpid` | Always 1 until M2 |
| 174 | `getuid` | Always 1000 |
| 175 | `geteuid` | Always 1000 |
| 176 | `getgid` | Always 1000 |
| 177 | `getegid` | Always 1000 |
| 178 | `gettid` | Always 1 until M2 |
| 214 | `brk` | |
| 215 | `munmap` | |
| 222 | `mmap` | Files are copied when mapped. No writable shared file mappings |
| 226 | `mprotect` | |
| 278 | `getrandom` | At most 1 MiB per call |
