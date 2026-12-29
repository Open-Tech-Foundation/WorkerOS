// Runs single ARM64 instructions natively (under qemu-aarch64) and records the
// resulting machine state. Input and output formats: see examples/cpudiff.rs.
#include <setjmp.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>

struct in { uint64_t insn, nzcv, sp, x[16], v[64]; };
struct out { uint64_t status, nzcv, qc, sp, x[16], v[64], mem; };

// call(in, out, code)
__asm__(
"call: stp x29,x30,[sp,#-176]!\n stp x19,x20,[sp,#16]\n stp x21,x22,[sp,#32]\n"
" stp x23,x24,[sp,#48]\n stp x25,x26,[sp,#64]\n stp x27,x28,[sp,#80]\n"
" stp d8,d9,[sp,#96]\n stp d10,d11,[sp,#112]\n stp d12,d13,[sp,#128]\n stp d14,d15,[sp,#144]\n"
" mov x28,x0\n mov x27,x1\n mov x26,x2\n mov x25,sp\n msr fpsr,xzr\n"
" add x9,x28,#152\n"
" ld1 {v0.2d-v3.2d},[x9],#64\n ld1 {v4.2d-v7.2d},[x9],#64\n ld1 {v8.2d-v11.2d},[x9],#64\n ld1 {v12.2d-v15.2d},[x9],#64\n"
" ld1 {v16.2d-v19.2d},[x9],#64\n ld1 {v20.2d-v23.2d},[x9],#64\n ld1 {v24.2d-v27.2d},[x9],#64\n ld1 {v28.2d-v31.2d},[x9],#64\n"
" ldr x9,[x28,#8]\n msr nzcv,x9\n ldr x9,[x28,#16]\n mov sp,x9\n"
" ldp x0,x1,[x28,#24]\n ldp x2,x3,[x28,#40]\n ldp x4,x5,[x28,#56]\n ldp x6,x7,[x28,#72]\n"
" ldp x8,x9,[x28,#88]\n ldp x10,x11,[x28,#104]\n ldp x12,x13,[x28,#120]\n ldp x14,x15,[x28,#136]\n"
" blr x26\n"
" stp x0,x1,[x27,#32]\n stp x2,x3,[x27,#48]\n stp x4,x5,[x27,#64]\n stp x6,x7,[x27,#80]\n"
" stp x8,x9,[x27,#96]\n stp x10,x11,[x27,#112]\n stp x12,x13,[x27,#128]\n stp x14,x15,[x27,#144]\n"
" mov x9,sp\n str x9,[x27,#24]\n mov sp,x25\n mrs x9,nzcv\n str x9,[x27,#8]\n"
" mrs x9,fpsr\n ubfx x9,x9,#27,#1\n str x9,[x27,#16]\n"
" add x9,x27,#160\n"
" st1 {v0.2d-v3.2d},[x9],#64\n st1 {v4.2d-v7.2d},[x9],#64\n st1 {v8.2d-v11.2d},[x9],#64\n st1 {v12.2d-v15.2d},[x9],#64\n"
" st1 {v16.2d-v19.2d},[x9],#64\n st1 {v20.2d-v23.2d},[x9],#64\n st1 {v24.2d-v27.2d},[x9],#64\n st1 {v28.2d-v31.2d},[x9],#64\n"
" ldp x19,x20,[sp,#16]\n ldp x21,x22,[sp,#32]\n ldp x23,x24,[sp,#48]\n ldp x25,x26,[sp,#64]\n ldp x27,x28,[sp,#80]\n"
" ldp d8,d9,[sp,#96]\n ldp d10,d11,[sp,#112]\n ldp d12,d13,[sp,#128]\n ldp d14,d15,[sp,#144]\n"
" ldp x29,x30,[sp],#176\n ret\n");
void call(struct in *, struct out *, void *);

static sigjmp_buf jb;
static void on_signal(int s) { siglongjmp(jb, s == SIGILL ? 1 : 2); }

#define CODE 0x20000000ul
#define DATA 0x10000000ul
static void *map(uint64_t at, size_t len, int prot) {
    void *p = mmap((void *)at, len, prot, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
    if (p == MAP_FAILED) { perror("mmap"); exit(2); }
    return p;
}

int main(int argc, char **argv) {
    FILE *fi = fopen(argv[1], "rb"), *fo = fopen(argv[2], "wb");
    if (!fi || !fo) { perror("open"); return 2; }
    fseek(fi, 0, SEEK_END);
    long n = ftell(fi) / sizeof(struct in);
    rewind(fi);
    struct in *in = malloc(n * sizeof *in);
    if (fread(in, sizeof *in, n, fi) != (size_t)n) return 2;
    uint32_t *code = map(CODE, n * 8, PROT_READ | PROT_WRITE);
    for (long i = 0; i < n; i++) { code[2 * i] = in[i].insn; code[2 * i + 1] = 0xd65f03c0; }
    mprotect(code, n * 8, PROT_READ | PROT_EXEC);
    __builtin___clear_cache((char *)code, (char *)code + n * 8);
    map(DATA - 65536, 65536 * 2 + 4096, PROT_NONE);
    uint8_t *data = map(DATA, 4096, PROT_READ | PROT_WRITE), init[4096];
    for (uint32_t i = 0; i < 4096; i++) init[i] = (i * 2654435761u) >> 24;

    stack_t ss = { .ss_sp = malloc(65536), .ss_size = 65536 };
    sigaltstack(&ss, 0);
    struct sigaction sa = { .sa_handler = on_signal, .sa_flags = SA_ONSTACK };
    sigaction(SIGILL, &sa, 0); sigaction(SIGSEGV, &sa, 0); sigaction(SIGBUS, &sa, 0);

    static struct out o;
    for (volatile long i = 0; i < n; i++) {
        memcpy(data, init, 4096);
        memset(&o, 0, sizeof o);
        int s = sigsetjmp(jb, 1);
        if (!s) call(&in[i], &o, &code[2 * i]);
        o.status = s;
        uint64_t h = 0xcbf29ce484222325ull;
        if (!s) for (int k = 0; k < 4096; k++) h = (h ^ data[k]) * 0x100000001b3ull;
        o.mem = h;
        fwrite(&o, sizeof o, 1, fo);
    }
    return fclose(fo);
}
