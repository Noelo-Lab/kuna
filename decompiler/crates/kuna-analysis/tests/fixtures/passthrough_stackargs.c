/* Calls with stack arguments on SysV x86-64 and AAPCS64, which fill float and integer argument
 * registers apart and list the float registers first. Nine integer parameters put the ninth on
 * the stack on AAPCS64 and the seventh to ninth on SysV, so every call below passes stack
 * arguments behind its registers.
 *
 * call_sc9 hands its double on in xmm0/d0 untouched and loads the nine integers; call_mix9 hands
 * its first integer on and loads a double for a callee that passes it, unread, to an import no
 * table states; call_mix9b loads every argument itself.
 *
 * Build (zig 0.16.0), for x86_64 and aarch64:
 *   zig cc -target <arch>-linux-gnu.2.38 -O2 -fPIC -shared -fno-sanitize=undefined \
 *          -Wl,-z,now -Wl,-S -o passthrough_stackargs_<arch>.so passthrough_stackargs.c */
extern double ext_scale(double);

#define LOCAL __attribute__((noinline, visibility("hidden")))

LOCAL double sc9(double x, long a, long b, long c, long d, long e, long f, long g, long h, long i) {
    return x * (a + b * 2 + c * 3 + d * 4 + e * 5 + f * 6 + g * 7 + h * 8 + i * 9);
}
double call_sc9(double x) { return sc9(x, 1, 2, 3, 4, 5, 6, 7, 8, 9) + 1.0; }

LOCAL long mix9(long a, long b, long c, long d, long e, long f, long g, long h, long i, double x) {
    return a + b * 2 + c * 3 + d * 4 + e * 5 + f * 6 + g * 7 + h * 8 + i * 9 + (long)ext_scale(x);
}
long call_mix9(long a) { return mix9(a, 2, 3, 4, 5, 6, 7, 8, 9, 2.5) + 1; }
long call_mix9b(void) { return mix9(1, 2, 3, 4, 5, 6, 7, 8, 9, 2.5) + 1; }
