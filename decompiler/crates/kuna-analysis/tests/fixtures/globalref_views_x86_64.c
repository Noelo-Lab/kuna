/* `globalref views` fixture: addresses a function uses at more than one type,
 * or at another type than it reads the storage at directly, and the end bound
 * of a pointer walk, which is the start of the object after the array: under
 * `on` it prints as that object (`v_bound`), which only `v_after` uses.
 * The direct reads in `v_narrow`, `v_carg`, `v_tick` and `v_tbl0` compute
 * with the type they are declared at: a header that declared them at the
 * type another view or another function uses (the long `v_wide` adds to, the
 * int `bumpi` bumps, a signed short, an array) would change what they return.
 * `main` does not call `v_tbl` or `v_tbl0`: the header cannot declare `tbl`
 * for both (an array and a scalar read), so a round trip only checks that it
 * declares neither.
 *
 * Build (non-PIE at 0x30000000 so a test harness can map the data at the same
 * addresses; -x drops the local symbols, so the data has no names):
 *   gcc -O0 -fno-builtin -fno-pie -no-pie -Wl,-Ttext-segment=0x30000000 -Wl,-x \
 *       -o globalref_views_x86_64 globalref_views_x86_64.c
 *
 * With -DGLOBALREF_CALLEES_ONLY only the callees are compiled: a round-trip
 * harness links them against the printed callers.
 */
#include <stdio.h>

__attribute__((noinline)) void zero(unsigned char *p, int n)
{
    while (n--)
        *p++ = 0;
}

__attribute__((noinline)) void seti(int *p, int v)
{
    *p = v;
}

__attribute__((noinline)) void dbl(int *p)
{
    *p = *p * 2;
}

__attribute__((noinline)) void setc(char *p, int v)
{
    *p = (char)v;
}

__attribute__((noinline)) long addl(long *p, long v)
{
    *p += v;
    return *p;
}

__attribute__((noinline)) void add64(unsigned long long *p)
{
    *p += 0x100000000ULL;
}

__attribute__((noinline)) void bumpi(int *p)
{
    *p += 1;
}

__attribute__((noinline)) long take(long x)
{
    return x * 3;
}

__attribute__((noinline)) unsigned int calc(unsigned int a, unsigned int b)
{
    return 6000000u / (a + b + 1);
}

#ifndef GLOBALREF_CALLEES_ONLY

static struct {
    int a;
    int b;
    int c;
} rec = {1, 2, 3};
static unsigned int word = 0x10000000u;
static unsigned char flags = 3;
static int arr[4] = {1, 2, 3, 4};
static long after = 100;
static unsigned long long big = 0x100000000ULL;
static unsigned int u = 0xfffffff0u;
static unsigned short tm[2];
static unsigned int tbl[4] = {0, 5, 6, 7};

int v_two(int v)
{
    zero((unsigned char *)&rec, sizeof rec);
    seti(&rec.a, v);
    return rec.a + rec.c;
}

unsigned int v_shift(void)
{
    dbl((int *)&word);
    return word >> 28;
}

int v_flags(int v)
{
    setc((char *)&flags, v);
    return flags > 100;
}

long v_bound(void)
{
    long sum = 0;
    for (int *p = arr; p != arr + 4; p++)
        sum += *p;
    return sum;
}

long v_after(long v)
{
    return addl(&after, v);
}

void v_wide(void)
{
    add64(&big);
}

unsigned int v_narrow(int v)
{
    seti((int *)&big, v);
    return *(unsigned int *)&big == 0;
}

long v_carg(void)
{
    bumpi((int *)&u);
    return take(u);
}

unsigned int v_tick(unsigned short now, unsigned short last, unsigned int slot)
{
    tm[slot & 1] = now - last;
    return calc(tm[0], tm[1]);
}

unsigned int v_tbl(int i)
{
    return tbl[i & 3];
}

int v_tbl0(int v)
{
    seti((int *)tbl, v);
    return tbl[0] == 0;
}

int main(void)
{
    int a = v_two(7);
    unsigned int b = v_shift();
    unsigned int c = v_shift();
    int d = v_flags(-1);
    int e = v_flags(5);
    long f = v_bound();
    long g = v_after(f);
    printf("%d %u %u %d %d %ld %ld\n", a, b, c, d, e, f, g);
    v_wide();
    unsigned int h = v_narrow(0);
    unsigned int i = v_narrow(3);
    long j = v_carg();
    long k = v_carg();
    unsigned int l = v_tick(40000, 1, 0);
    unsigned int m = v_tick(50000, 2, 1);
    printf("%u %u %ld %ld %u %u\n", h, i, j, k, l, m);
    return 0;
}

#endif
