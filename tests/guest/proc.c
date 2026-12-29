// Processes, signals, pipes, terminals: prints the same on Linux and WorkerOS.
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <setjmp.h>
#include <signal.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <sys/mman.h>
#include <sys/select.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <ucontext.h>
#include <unistd.h>

extern char **environ;
static char *self;
static volatile sig_atomic_t hits;
static void count(int s) { hits += s; }
static pid_t child(void) { fflush(stdout); return fork(); }
static int reap(pid_t p) { int st = -1; while (waitpid(p, &st, 0) < 0 && errno == EINTR); return st; }

static void forks(void) {
  int shared_is = 1, *shared = mmap(0, 4096, 3, MAP_SHARED | MAP_ANONYMOUS, -1, 0), st;
  pid_t p = child();
  if (!p) { shared_is = 2; *shared = 5; _exit(42); }
  st = reap(p);
  printf("fork: exit %d private %d shared %d\n", WEXITSTATUS(st), shared_is, *shared);
  if (!(p = child())) { raise(SIGTERM); _exit(0); }
  st = reap(p);
  printf("killed by %d\n", WIFSIGNALED(st) ? WTERMSIG(st) : 0);
  printf("no children: %d\n", wait(0) < 0 && errno == ECHILD);
  char *av[] = {self, "echo-args", "a b", "", "c", 0};
  if (!(p = child())) { execv(self, av); _exit(99); }
  printf("exec: %d\n", WEXITSTATUS(reap(p)));
  fflush(stdout);
  printf("spawn: %d\n", posix_spawn(&p, self, 0, 0, av, environ));
  st = reap(p);
  siginfo_t si = {0};
  if (!(p = child())) _exit(9);
  int a = waitid(P_PID, p, &si, WEXITED | WNOWAIT), b = si.si_pid == p;
  printf("waitid: %d %d %d again %d\n", a, b, si.si_status, WEXITSTATUS(reap(p)));
#ifndef __GLIBC__ // QEMU does not share memory after vfork, which glibc needs here
  printf("missing: %d\n", posix_spawn(&p, "/no/such", 0, 0, av, environ) == ENOENT);
#endif
  if (!(p = vfork())) _exit(6);
  printf("vfork: %d\n", WEXITSTATUS(reap(p)));
  // many at once, collected in any order
  int sum = 0;
  for (int i = 0; i < 40; i++) if (!child()) _exit(i);
  while (wait(&st) > 0) sum += WEXITSTATUS(st);
  printf("40 children: %d\n", sum);
}

static void script(void) {
  int fd = open("t.sh", O_CREAT | O_WRONLY | O_TRUNC, 0755);
  dprintf(fd, "#!%s echo-args\nignored\n", self);
  close(fd);
  pid_t p = child();
  if (!p) { execl("./t.sh", "x", "1", "2", (char *)0); _exit(98); }
  printf("script: %d\n", WEXITSTATUS(reap(p)));
  chmod("t.sh", 0644);
  if (!(p = child())) { execl("./t.sh", "x", (char *)0); _exit(errno == EACCES ? 1 : 2); }
  printf("not executable: %d\n", WEXITSTATUS(reap(p)));
  unlink("t.sh");
}

static void pipes(void) {
  int a[2], n; pipe(a);
  static char buf[300000];
  pid_t p = child();
  if (!p) { close(a[0]); memset(buf, 'x', sizeof buf); _exit(write(a[1], buf, sizeof buf) != sizeof buf); }
  close(a[1]);
  long total = 0;
  while ((n = read(a[0], buf, 7000)) > 0) total += n;
  printf("pipe: %ld exit %d\n", total, WEXITSTATUS(reap(p)));
  close(a[0]);
  pipe(a); close(a[0]);
  if (!(p = child())) { write(a[1], "x", 1); _exit(0); }
  printf("broken pipe: signal %d\n", WTERMSIG(reap(p)));
  signal(SIGPIPE, SIG_IGN);
  int r = write(a[1], "x", 1);
  printf("ignored: %d %d\n", r, errno == EPIPE);
  signal(SIGPIPE, SIG_DFL);
  close(a[1]);
}

static jmp_buf env;
static void *fault_at;
static void segv(int s, siginfo_t *i, void *u) { fault_at = i->si_addr; siglongjmp(env, i->si_code); }
static void skip(int s, siginfo_t *i, void *u) { ((ucontext_t *)u)->uc_mcontext.pc += 4; hits = i->si_code; }
static void on_alt(int s) { char here; stack_t st; sigaltstack(0, &st); hits = (&here > (char *)st.ss_sp) && st.ss_flags == SS_ONSTACK; }
static void fp(int s) { volatile double d = 3; for (int i = 0; i < 9; i++) d *= 1.5; hits = 1; }

static void signals(void) {
  struct sigaction sa = {.sa_handler = count};
  sigset_t set, old;
  sigaction(SIGUSR1, &sa, 0);
  raise(SIGUSR1);
  printf("handler: %d\n", (int)hits);
  hits = 0; sigemptyset(&set); sigaddset(&set, SIGUSR1);
  sigprocmask(SIG_BLOCK, &set, &old);
  raise(SIGUSR1); raise(SIGUSR1);
  sigpending(&set);
  printf("blocked: %d pending %d\n", (int)hits, sigismember(&set, SIGUSR1));
  sigsuspend(&old);
  printf("suspend: %d %d\n", (int)hits, errno == EINTR);
  sigprocmask(SIG_SETMASK, &old, 0);

  // a read is interrupted, or restarted with SA_RESTART
  int a[2]; char c = 0; pipe(a);
  for (int restart = 0; restart < 2; restart++) {
    sa.sa_flags = restart ? SA_RESTART : 0;
    sigaction(SIGUSR1, &sa, 0);
    pid_t me = getpid(), p = child();
    if (!p) { usleep(100000); kill(me, SIGUSR1); usleep(100000); write(a[1], "z", 1); _exit(0); }
    errno = 0; int n = read(a[0], &c, 1);
    printf("restart %d: %d %d\n", restart, n, errno == EINTR);
    reap(p);
    if (!restart) read(a[0], &c, 1);
  }
  struct sigaction f = {.sa_sigaction = segv, .sa_flags = SA_SIGINFO};
  sigaction(SIGSEGV, &f, 0);
  int code = sigsetjmp(env, 1);
  if (!code) *(volatile int *)0x1230 = 1;
  printf("segv: %p code %d\n", fault_at, code);
  char *ro = mmap(0, 4096, PROT_READ, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  code = sigsetjmp(env, 1);
  if (!code) *ro = 1;
  printf("read-only: %d code %d\n", fault_at == ro, code);
  f.sa_sigaction = skip;
  sigaction(SIGTRAP, &f, 0);
  __asm__("brk #0");
  printf("resumed after a breakpoint: %d\n", (int)hits);
  static char alt[65536];
  stack_t st = {.ss_sp = alt, .ss_size = sizeof alt};
  sigaltstack(&st, 0);
  struct sigaction o = {.sa_handler = on_alt, .sa_flags = SA_ONSTACK | SA_RESETHAND};
  sigaction(SIGUSR2, &o, &sa);
  raise(SIGUSR2); sigaction(SIGUSR2, 0, &sa);
  printf("alternate stack: %d reset %d\n", (int)hits, sa.sa_handler == SIG_DFL);
  signal(SIGUSR1, fp);
  register double keep __asm__("d9") = 1.25; double low = 2.5;
  __asm__ volatile("" : "+w"(keep), "+w"(low));
  raise(SIGUSR1);
  printf("float registers survive: %g %g\n", keep, low);

  pid_t p = child(); int w;
  if (!p) { for (;;) pause(); }
  kill(p, SIGSTOP); waitpid(p, &w, WUNTRACED);
  printf("stopped: %d %d\n", WIFSTOPPED(w), WSTOPSIG(w) == SIGSTOP);
  kill(p, SIGCONT); waitpid(p, &w, WCONTINUED);
  printf("continued: %d\n", WIFCONTINUED(w));
  kill(p, SIGKILL); waitpid(p, &w, 0);
  printf("killed: %d\n", WTERMSIG(w));
}

static void waiting(void) {
  struct timespec t0, t1, d = {0, 50000000};
  clock_gettime(CLOCK_MONOTONIC, &t0); nanosleep(&d, 0); clock_gettime(CLOCK_MONOTONIC, &t1);
  long ms = (t1.tv_sec - t0.tv_sec) * 1000 + (t1.tv_nsec - t0.tv_nsec) / 1000000;
  printf("sleep: %d\n", ms >= 49 && ms < 5000);
  int a[2]; pipe(a);
  struct pollfd pf = {a[0], POLLIN, 0};
  printf("poll timeout: %d\n", poll(&pf, 1, 20));
  pid_t p = child();
  if (!p) { usleep(50000); write(a[1], "q", 1); _exit(0); }
  printf("poll: %d %d\n", poll(&pf, 1, -1), pf.revents);
  fd_set rs; FD_ZERO(&rs); FD_SET(a[0], &rs);
  printf("select: %d %d\n", select(a[0] + 1, &rs, 0, 0, 0), FD_ISSET(a[0], &rs) != 0);
  reap(p);
  int ep = epoll_create1(0), ev = eventfd(0, 0);
  struct epoll_event e = {.events = EPOLLIN | EPOLLET, .data.u32 = 7}, got[4];
  epoll_ctl(ep, EPOLL_CTL_ADD, ev, &e);
  printf("epoll: %d", epoll_wait(ep, got, 4, 0));
  eventfd_write(ev, 3);
  int n = epoll_wait(ep, got, 4, -1);
  printf(" %d %d", n, got[0].data.u32);
  printf(" %d\n", epoll_wait(ep, got, 4, 10));
  eventfd_t v; eventfd_read(ev, &v);
  printf("eventfd: %d\n", (int)v);
}

static void terminals(void) {
  int m = posix_openpt(O_RDWR | O_NOCTTY); grantpt(m); unlockpt(m);
  char *name = ptsname(m), b[200]; int n;
  pid_t p = child();
  if (!p) {
    setsid(); int s = open(name, O_RDWR);
    dup2(s, 0); dup2(s, 1); dup2(s, 2); close(m);
    struct sigaction sa = {.sa_handler = count}; sigaction(SIGINT, &sa, 0); hits = 0; // no SA_RESTART
    dprintf(1, "tty %d fg %d\n", isatty(0), tcgetpgrp(0) == getpid());
    n = read(0, b, sizeof b); dprintf(1, "got %d\n", n);
    n = read(0, b, sizeof b); dprintf(1, "int %d %d\n", n, hits == SIGINT);
    _exit(3);
  }
  FILE *f = fdopen(m, "r+"); setbuf(f, 0);
  fgets(b, sizeof b, f); printf("pty: %s", b);
  write(m, "hey\n", 4);
  for (int i = 0; i < 2; i++) { fgets(b, sizeof b, f); printf("pty: %s", b); }
  usleep(50000);
  write(m, "\003", 1);
  fgets(b, sizeof b, f); printf("pty: %s", b);
  printf("pty exit: %d\n", WEXITSTATUS(reap(p)));
  printf("hang up: %d %d\n", (int)read(m, b, 9), errno == EIO);
}

static int cmp(const void *a, const void *b) { return strcmp(*(char **)a, *(char **)b); }
static void files(void) {
  mkdir("d", 0755); mkdir("d/s", 0700); close(open("d/f", O_CREAT | O_WRONLY, 0640)); symlink("f", "d/l"); link("d/f", "d/h");
  char *names[20]; int n = 0; struct dirent *e; DIR *d = opendir("d");
  while ((e = readdir(d))) if (n < 20) { asprintf(&names[n], "%s:%d", e->d_name, e->d_type); n++; }
  closedir(d); qsort(names, n, sizeof *names, cmp);
  for (int i = 0; i < n; i++) printf("%s ", names[i]);
  struct stat st; stat("d/f", &st); printf("mode %o links %d\n", st.st_mode, (int)st.st_nlink);
  rename("d/f", "d/g"); printf("rename: %d\n", access("d/f", F_OK) < 0 && !access("d/g", R_OK));
  int fd = open("d/g", O_RDWR | O_APPEND); write(fd, "abcdef", 6); ftruncate(fd, 5); truncate("d/g", 3);
  char b[9] = {0}; pread(fd, b, 9, 1); printf("truncate: %s\n", b);
  struct timespec ts[2] = {{5, 0}, {1000000000, 0}}; futimens(fd, ts); fstat(fd, &st); printf("mtime %ld\n", (long)st.st_mtime);
  close(fd);
  printf("busy dir: %d\n", rmdir("d") < 0 && errno == ENOTEMPTY);
  chdir("d"); unlink("g"); unlink("h"); unlink("l"); rmdir("s"); chdir(".."); printf("cleaned: %d\n", rmdir("d"));
}

int main(int c, char **v) {
  if (c > 1 && !strcmp(v[1], "echo-args")) {
    printf("args:"); for (int i = 2; i < c; i++) printf(" [%s]", v[i]);
    puts(""); return c;
  }
  self = realpath("/proc/self/exe", 0);
  forks(); script(); pipes(); signals(); waiting(); terminals(); files();
}
