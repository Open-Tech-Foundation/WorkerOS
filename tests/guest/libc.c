// Exercises the C library broadly. Output must not depend on addresses or time.
#include <errno.h>
#include <fcntl.h>
#include <math.h>
#include <setjmp.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

static uint64_t seed = 1;
static uint64_t rnd(void) { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; return seed; }
static int cmp(const void *a, const void *b) {
    uint32_t x = *(uint32_t *)a, y = *(uint32_t *)b;
    return (x > y) - (x < y);
}
static uint64_t hash(const void *p, size_t n) {
    const uint8_t *b = p; uint64_t h = 0xcbf29ce484222325ull;
    while (n--) h = (h ^ *b++) * 0x100000001b3ull;
    return h;
}

int main(void) {
    // formatting and parsing
    printf("%d %u %lld %x %#o %5d|%-5d|%05d %c %s %.3s %%\n", -5, 7u, -1ll << 62, 0xbeef, 8, 42, 42, 42, 'x', "str", "abcdef");
    printf("%f %.10e %g %a %Lf\n", 3.14159, 1.0 / 3, 1e100, 0.1, 1.0L / 7);
    printf("%.17g %.17g %g\n", strtod("0.1", 0), strtod("1.7976931348623157e308", 0), strtod("nan", 0) != 0 ? 1.0 : 0.0);
    printf("%ld %lu %d\n", strtol("-0x7f", 0, 16), strtoul("777", 0, 8), atoi("123abc"));

    // maths
    double sum = 0; float fsum = 0;
    for (int i = 1; i < 2000; i++) {
        double x = i / 7.0;
        sum += sin(x) * cos(x) + sqrt(x) + log(x) - exp(-x) + pow(x, 0.3) + atan2(x, 3) + fmod(x, 1.7) + fma(x, x, -1);
        fsum += sinf(x) + floorf(x) + roundf(x) + cbrtf(x);
    }
    printf("%.15g %.8g\n", sum, fsum);

    // sorting, memory and string functions at many sizes and alignments
    uint32_t *a = malloc(200000 * 4);
    for (int i = 0; i < 200000; i++) a[i] = rnd();
    qsort(a, 200000, 4, cmp);
    int ok = 1;
    for (int i = 1; i < 200000; i++) ok &= a[i - 1] <= a[i];
    printf("sorted %d %016llx\n", ok, (unsigned long long)hash(a, 200000 * 4));
    free(a);
    uint8_t *b = calloc(1, 8192), *d = calloc(1, 8192);
    for (int i = 0; i < 8192; i++) b[i] = rnd();
    uint64_t h = 0;
    for (int n = 0; n < 700; n++) {
        int s = rnd() % 64, t = rnd() % 64;
        memcpy(d + t, b + s, n); memmove(d + t + 5, d + t, n); memset(d + 3000 + t, n, n);
        b[4000 + n] = 0;
        h = h * 31 + hash(d, 4096) + strlen((char *)b + 3000 + n) + (memcmp(b, d, n) > 0) + (memchr(b, n, 4096) != 0);
    }
    printf("strings %016llx %s\n", (unsigned long long)h, strstr("the quick brown fox", "brown"));

    // allocation churn
    void *p[500] = {0};
    for (int i = 0; i < 60000; i++) {
        int k = rnd() % 500; size_t n = rnd() % (i % 100 ? 3000 : 300000) + 1;
        p[k] = i % 3 ? (free(p[k]), malloc(n)) : realloc(p[k], n);
        if (!p[k]) { puts("malloc failed"); return 1; }
        memset(p[k], k, n > 64 ? 64 : n);
    }
    ok = 1;
    for (int k = 0; k < 500; k++) if (p[k]) ok &= *(uint8_t *)p[k] == (uint8_t)k;
    printf("malloc %d\n", ok);

    // files
    FILE *f = fopen("/tmp/workeros-guest", "w+");
    if (!f) { perror("fopen"); return 1; }
    for (int i = 0; i < 3000; i++) fprintf(f, "line %d\n", i);
    fseek(f, 0, SEEK_SET);
    char line[64]; int lines = 0;
    while (fgets(line, sizeof line, f)) lines++;
    struct stat st; fstat(fileno(f), &st);
    printf("file %d lines, %lld bytes, regular %d, last %s", lines, (long long)st.st_size, S_ISREG(st.st_mode), line);
    fflush(f);
    char *m = mmap(0, st.st_size, PROT_READ, MAP_PRIVATE, fileno(f), 0);
    printf("mapped %.6s\n", m);
    munmap(m, st.st_size);
    fclose(f);
    printf("missing: %d %s\n", open("/no/such", O_RDONLY), strerror(errno));

    // control flow, clocks, and self-made code
    static jmp_buf j; volatile int n = 0;
    if (setjmp(j) < 5) { n++; longjmp(j, n); }
    struct timespec t1, t2;
    clock_gettime(CLOCK_MONOTONIC, &t1); clock_gettime(CLOCK_MONOTONIC, &t2);
    printf("longjmp %d, clock %d, year ok %d\n", n, t2.tv_sec > t1.tv_sec || t2.tv_nsec >= t1.tv_nsec, time(0) > 1700000000);
    uint32_t *code = mmap(0, 4096, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    int total = 0;
    for (uint32_t i = 0; i < 100; i++) {
        code[0] = 0x52800000 | i << 5; code[1] = 0xd65f03c0; // mov w0, #i; ret
        __builtin___clear_cache((char *)code, (char *)(code + 2));
        total += ((int (*)(void))code)();
    }
    printf("generated code %d\n", total);

    // atomics through exclusives
    static int counter; static __int128 wide;
    for (int i = 0; i < 1000; i++) {
        __atomic_fetch_add(&counter, 3, __ATOMIC_SEQ_CST);
        int e = counter; __atomic_compare_exchange_n(&counter, &e, e - 1, 0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE);
        wide = wide * 3 + i;
    }
    printf("atomics %d %016llx\n", counter, (unsigned long long)(wide % 1000000007));
    return 7;
}
