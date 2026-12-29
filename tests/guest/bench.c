// A mixed workload for measuring interpreter speed.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
int main(void) {
    enum { N = 4000000 };
    uint8_t *s = calloc(N, 1);
    int primes = 0;
    for (int i = 2; i < N; i++) if (!s[i]) { primes++; for (long j = (long)i * i; j < N; j += i) s[j] = 1; }
    double m[60][60], r[60][60];
    for (int i = 0; i < 60; i++) for (int j = 0; j < 60; j++) m[i][j] = (i * j % 7) / 8.0;
    for (int t = 0; t < 10; t++) {
        for (int i = 0; i < 60; i++) for (int j = 0; j < 60; j++) { double x = 0; for (int k = 0; k < 60; k++) x += m[i][k] * m[k][j]; r[i][j] = x / 60; }
        memcpy(m, r, sizeof m);
    }
    uint32_t c = ~0u;
    for (int i = 0; i < 2000000; i++) { c ^= s[i]; for (int k = 0; k < 8; k++) c = c >> 1 ^ (0xedb88320 & -(c & 1)); }
    printf("%d %g %08x\n", primes, m[3][4], c);
}
