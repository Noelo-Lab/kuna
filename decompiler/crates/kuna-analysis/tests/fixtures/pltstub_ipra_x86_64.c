/* A shared object that calls its own exports through their PLT stubs, where GCC keeps an
 * argument in a call-clobbered register across a call to a local function whose clobbers it knows
 * (-fipa-ra, on from -O2) and reads it after the call: `fb` reads `x` in XMM0 after `barrier`,
 * `fd` reads `c` in RDX after it. `fx` and `fz` call `helper`, which leaves registers alone, and
 * read nothing past their lists after it.
 * Build (GCC 14.2.0): x86_64-linux-musl-gcc -O2 -fPIC -shared -nostdlib -Wl,-z,now \
 *            -o pltstub_ipra_x86_64.so pltstub_ipra_x86_64.c */
long sink, sink2;
static long acc;
static __attribute__((noinline)) void barrier(void) { __asm__ volatile(""); }
static __attribute__((noinline)) long helper(long a) { acc += a; return a * 2; }
__attribute__((noinline)) double fb(long a, double x) { sink = a; barrier(); return x * 2.0; }
__attribute__((noinline)) long fd(long a, long b, long c) { sink = a + b; barrier(); sink2 = c; return 7; }
__attribute__((noinline)) double fx(long a, double x) { long r = helper(a); return x + (double)r; }
__attribute__((noinline)) long fz(long a, long b, long c) { long r = helper(a + b); return r + c; }
double call_fb(long a, double x) { return fb(a, x) + 1.0; }
long call_fd(long a, long b, long c) { return fd(a, b, c) + 1; }
double call_fx(long a, double x) { return fx(a, x) + 1.0; }
long call_fz(long a, long b, long c) { return fz(a, b, c) + 1; }
