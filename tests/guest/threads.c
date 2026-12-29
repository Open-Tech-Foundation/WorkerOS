// Threads, mutexes, conditions and fork together, many times.
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <signal.h>
#include <sys/wait.h>
#include <unistd.h>
static pthread_mutex_t m = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t not_empty = PTHREAD_COND_INITIALIZER, not_full = PTHREAD_COND_INITIALIZER;
static int queue[4], len, sum; static long plain; static _Atomic long atom; static __thread int mine;
static void *adder(void *a) {
  for (int i = 0; i < 5000; i++) { pthread_mutex_lock(&m); plain++; pthread_mutex_unlock(&m); atom++; mine++; }
  return (void *)(long)mine;
}
static void *produce(void *a) {
  for (int i = 1; i <= 500; i++) {
    pthread_mutex_lock(&m); while (len == 4) pthread_cond_wait(&not_full, &m);
    queue[len++] = i; pthread_cond_signal(&not_empty); pthread_mutex_unlock(&m);
  }
  return 0;
}
static void *consume(void *a) {
  for (int i = 1; i <= 500; i++) {
    pthread_mutex_lock(&m); while (!len) pthread_cond_wait(&not_empty, &m);
    sum += queue[--len]; pthread_cond_signal(&not_full); pthread_mutex_unlock(&m);
  }
  return 0;
}
static void *forker(void *a) {
  long ok = 0;
  for (int i = 0; i < 10; i++) {
    pid_t p = fork(); int st;
    if (!p) { char *b = malloc(100000); for (int j = 0; j < 100000; j += 4096) b[j] = 1; _exit(b[4096] + i); }
    ok += waitpid(p, &st, 0) == p && WEXITSTATUS(st) == i + 1;
  }
  return (void *)ok;
}
int main(void) {
  pthread_t t[8]; void *r; long each = 0, forks = 0;
  for (int i = 0; i < 8; i++) pthread_create(&t[i], 0, adder, 0);
  for (int i = 0; i < 8; i++) { pthread_join(t[i], &r); each += (long)r; }
  printf("%ld %ld %ld\n", plain, atom, each);
  for (int i = 0; i < 8; i++) pthread_create(&t[i], 0, i & 1 ? produce : consume, 0);
  for (int i = 0; i < 8; i++) pthread_join(t[i], 0);
  printf("queue %d left %d\n", sum, len);
  for (int i = 0; i < 4; i++) pthread_create(&t[i], 0, forker, 0);
  for (int i = 0; i < 4; i++) { pthread_join(t[i], &r); forks += (long)r; }
  printf("forks %ld\n", forks);
}
