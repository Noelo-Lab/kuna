/* armfloatargs stack-variadic fixture: ARM hard-float double parameters a
 * function hands to a printf-style callee on the stack (`vstr dN,[sp]`).
 *
 * arm-linux-gnueabihf-gcc -O2 -marm -mfpu=vfpv3-d16 -c armfloatargs_stackvararg.c -o armfloatargs_stackvararg_arm.o
 * arm-linux-gnueabihf-gcc -O2 -mthumb -mfpu=vfpv3-d16 -c armfloatargs_stackvararg.c -o armfloatargs_stackvararg_thumb.o
 *
 * GCC fortifies printf to __printf_chk(flag, fmt, ...): flag and fmt take r0
 * and r1, m and n take r2 and r3, so an 8-byte argument goes to [sp].
 *
 * Synthetic regression source, licensed with this repository (Apache-2.0).
 */
#include <stdio.h>

/* A double the format prints with %lf. */
__attribute__((noinline)) void show_s(int m, int n, double d) { printf("%d %d %lf\n", m, n, d); }
/* Callers that forward the double and that compute it. */
void caller_s(int m, int n, double d) { show_s(m, n, d); }
void call_s(int n) { show_s(n, n, n * 2.0); }
/* Controls: a long long the core registers store to the same slot, a double's
 * bits and two floats the format prints as one 64-bit integer, and below a
 * format the program rewrites before the call. */
__attribute__((noinline)) void show_ll(int m, int n, long long v) { printf("%d %d %lld\n", m, n, v); }
__attribute__((noinline)) void show_bits(int m, int n, double d) { unsigned long long u; __builtin_memcpy(&u, &d, 8); printf("%d %d %llx\n", m, n, u); }
__attribute__((noinline)) void show_two(int m, int n, float a, float b) { struct { float x, y; } p = { a, b }; unsigned long long u; __builtin_memcpy(&u, &p, 8); printf("%d %d %llx\n", m, n, u); }
/* Control: a format in writable data, changed to %llx before the call. */
char fmt_mut[16] = "%d %d %lf\n";
__attribute__((noinline)) void show_mut(int m, int n, double d) { __builtin_memcpy(fmt_mut + 7, "llx\n", 5); printf(fmt_mut, m, n, d); }
