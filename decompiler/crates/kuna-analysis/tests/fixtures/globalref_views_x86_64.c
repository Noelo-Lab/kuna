/* `globalref views` fixture: addresses a function uses at more than one type,
 * or at another type than it reads the storage at directly, and the end bound
 * of a pointer walk, which is the start of the object after the array: under
 * `on` it prints as that object (`v_bound`), which only `v_after` uses.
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
    return 0;
}

#endif
