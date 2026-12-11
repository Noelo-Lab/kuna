/* kuna `tailform` fixture: function tails holding a loop whose guard
   `looptest` drops.  note() logs each value it sees.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -fno-inline -fno-tree-vectorize -o tailclaim_gcc_O2_x86_64 tailclaim.c  */
#include <stdio.h>
#include <stdlib.h>

long seen[64];
int nseen;

__attribute__((noinline, noipa)) void note(long v)
{
    if (nseen < 64)
        seen[nseen++] = v;
}

long total(const long *p, long n)
{
    if (__builtin_expect(!p, 0))
        abort();
    long s = 0;
    for (long i = 0; i < n; i++)
        s += p[i];
    return s;
}

void each(const long *p, long n, int on)
{
    if (!on)
        return;
    note(n);
    for (long i = 0; i < n; i++)
        note(p[i]);
}

int count_pos(const long *p, long n)
{
    int c = 0;
    if (p) {
        for (long i = 0; i < n; i++)
            if (p[i] > 0)
                c++;
        note(c);
    }
    return c;
}

long scaled(const long *p, long n, long k)
{
    if (__builtin_expect(k == 0, 0)) {
        fprintf(stderr, "zero scale\n");
        exit(2);
    }
    long s = 0;
    for (long i = 0; i < n; i++)
        s += p[i] * k;
    return s;
}

void assign_codes(int *code, const unsigned char *len, int lo, int hi, int n)
{
    int vec = 0;
    for (int k = lo; k <= hi; k++) {
        for (int i = 0; i < n; i++)
            if (len[i] == k) {
                code[i] = vec;
                vec++;
            }
        vec <<= 1;
    }
}

long top_bits(unsigned long a, unsigned long d)
{
    if (__builtin_expect(d == 0, 0))
        abort();
    long c = 0;
    if (a) {
        int s = 63;
        while (!(a >> s))
            s--;
        for (int i = 0; i < s; i++)
            c += (long)(d >> i) & 1;
        note(c);
    }
    return c;
}

#ifndef TAILCLAIM_NO_MAIN
int main(void)
{
    long l[3] = {1, -2, 3};
    each(l, 3, 1);
    printf("%ld %d %d\n", total(l, 3), count_pos(l, 3), nseen);
    return 0;
}
#endif
