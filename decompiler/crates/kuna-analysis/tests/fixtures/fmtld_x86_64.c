/* formatstring: a long double vararg on x86-64 System V.
 *
 * A long double travels in memory, in a 16-byte, 16-aligned stack slot,
 * whatever argument registers are free. ratio, pair and two pass theirs with
 * registers to spare. wide's __printf_chk takes its flag and format in two
 * registers, so the fifth int goes on the stack, the long double skips 8
 * bytes of padding to its 16-byte slot, and the int after it follows that
 * slot. vsum is variadic but has no format. glibc reads lld's %Ld as a long
 * long and other C libraries reject it.
 *
 * gcc -O2 -o fmtld_x86_64 fmtld_x86_64.c  (Ubuntu GCC 11.4.0, x86-64)
 */
#include <stdarg.h>
#include <stdio.h>

__attribute__((noinline)) int ratio(unsigned long n, int base) {
    long double v = (long double)n / base;
    return printf("%.1Lf\n", v);
}

__attribute__((noinline)) int pair(int k, unsigned long n) {
    long double v = (long double)n / 3;
    return printf("%d %Lf %d\n", k, v, k + 1);
}

__attribute__((noinline)) int wide(int a, int b, int c, int d, int e, unsigned long n) {
    long double v = (long double)n / 7;
    return printf("%d %d %d %d %d %Lf %d\n", a, b, c, d, e, v, a + e);
}

__attribute__((noinline)) int two(int w, unsigned long n) {
    long double v = (long double)n / 9;
    return printf("%*Lf %Lg\n", w, v, v * 2);
}

__attribute__((noinline)) long double vsum(int n, ...) {
    va_list ap;
    long double s = 0;
    va_start(ap, n);
    while (n-- > 0)
        s += va_arg(ap, long double);
    va_end(ap);
    return s;
}

__attribute__((noinline)) int nonfmt(unsigned long n) {
    long double v = (long double)n / 5;
    return (int)vsum(2, v, v + 1);
}

__attribute__((noinline)) int lld(long long q) { return printf("%Ld\n", q); }

int main(int argc, char **argv) {
    unsigned long n = (unsigned long)argc * 1000;
    (void)argv;
    return ratio(n, 1024) + pair(argc, n) + wide(1, 2, 3, 4, argc, n) + two(argc + 4, n) + nonfmt(n) +
           lld(argc);
}
