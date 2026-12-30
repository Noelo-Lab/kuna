/* A function that hands its own three arguments to a callee whose body ends in
 * bytes that are no instruction (libcares ppc64el ares_streq, ares_strcmp).
 *
 * callargs_cutforward_x86_64.so:
 *   gcc 11.4.0 -O2 -fPIC -shared -nostdlib -s -Wl,-Bsymbolic -Wl,-z,noseparate-code
 * callargs_cutforward_riscv64.so:
 *   riscv64-linux-gnu-gcc 12.2.0 -O2 -fPIC -shared -nostdlib -s -Wl,-Bsymbolic
 */
#define NI __attribute__((noipa))
#ifdef __x86_64__
#define BAD ".byte 0x06"
#else
#define BAD ".long 0"
#endif
volatile long g;
NI long cut(char *a, char *b, long n)
{
    if (!a)
        return g;
    g = b[n];
    if (n > 7) {
        __asm__ volatile(BAD);
        g = *a;
    }
    return n + g;
}
NI int fwd(char *a, char *b, long n) { return cut(a, b, n) == 0; }
