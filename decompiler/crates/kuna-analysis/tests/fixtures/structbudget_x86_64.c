/* structbudget fixture: a constructor with more callers than the convergence
 * sweep may print again (x86-64).
 *
 * `slab_new` fills two of a header's four fields and `slab_own` the others, so
 * `structmerge flow` has a wider record for both. Each `big` function is about a
 * hundred lines long and returns the payload behind a header of the 16 bytes
 * `slab_new` fills: `&slab_new(..)[1]`, which is another address once the record
 * is 32 bytes wide.
 *
 * Build (symbols kept, no DWARF):
 *   gcc -O2 -fno-stack-protector -fcf-protection=none \
 *       -o structbudget_x86_64 structbudget_x86_64.c
 */
#include <stdio.h>
#include <stdlib.h>
#define NI __attribute__((noinline))
struct slab { long size; int tag; int refs; long owner; long extra; };
long g[8];
NI long tick(long a, long b) { g[a & 7] += b; return g[b & 7] ^ a; }
NI struct slab *slab_new(long n, int tag)
{
    struct slab *s;
    if (n > 4096) {
        g[0]++;
        return NULL;
    }
    s = calloc(1, n + sizeof *s);
    if (!s)
        return NULL;
    g[1]++;
    s->size = n;
    s->tag = tag;
    return s;
}
NI long slab_size(long n) { return slab_new(n, 2)->size; }
NI long slab_own(struct slab *s, long o)
{
    s->owner = o;
    s->extra = o + 1;
    s->refs = 2;
    return s->size + s->tag;
}
NI long slab_use(long x)
{
    struct slab *s = slab_new(x, 4);
    long r;
    if (!s)
        return 1;
    r = slab_own(s, x);
    return r + s->extra + s->refs;
}
#define T(k) s += tick(s, k);
#define T10(k) T(k) T(k + 1) T(k + 2) T(k + 3) T(k + 4) T(k + 5) T(k + 6) T(k + 7) T(k + 8) T(k + 9)
#define BIG(n) NI void *big##n(long x) { long s = x; T10(n) T10(n * 3) T10(n * 5) T10(n * 7) \
    return (char *)slab_new(s & 63, n) + 16; }
#define EACH(F) F(1) F(2) F(3) F(4) F(5) F(6) F(7) F(8) F(9) F(10) F(11) F(12) F(13) F(14) F(15) \
    F(16) F(17) F(18) F(19) F(20) F(21) F(22) F(23) F(24) F(25) F(26) F(27) F(28) F(29) F(30)
EACH(BIG)
#define CALL(n) s += *(long *)big##n(argc);
int main(int argc, char **argv)
{
    long s = slab_size(argc) + slab_use(argc);
    EACH(CALL)
    printf("%ld %s\n", s, argv[0]);
    return 0;
}
