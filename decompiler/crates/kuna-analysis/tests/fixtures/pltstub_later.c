/* A shared object that calls its own exports through their PLT stubs, where GCC keeps an argument
 * in a call-clobbered register across a call to a local function whose clobbers it knows
 * (-fipa-ra, on from -O2) and then hands it on, unread: `l1` and `l3` keep `x` across the call and
 * jump to `use@plt`, `l2` jumps to the local `suse`, `l4` calls `use@plt` and returns, and `sy`
 * keeps `b` across the call and hands it to the kernel.
 * Build (GCC 14.2.0), in this directory:
 *   x86_64-linux-musl-gcc -O2 -fPIC -shared -nostdlib -Wl,-z,now -o pltstub_later_x86_64.so pltstub_later.c
 *   aarch64-linux-musl-gcc -O2 -fPIC -shared -nostdlib -Wl,-z,now -o pltstub_later_aarch64.so pltstub_later.c */
long sink;
static __attribute__((noinline)) long bl(void) { __asm__ volatile(""); return 0; }
static __attribute__((noinline)) void bv(void) { __asm__ volatile(""); }
__attribute__((noinline)) long use(double x) { return (long)(x * 3.0); }
static __attribute__((noinline)) long suse(double x) { return (long)(x * 5.0); }
__attribute__((noinline)) long l1(long a, double x) { sink = a + bl(); return use(x); }
__attribute__((noinline)) long l2(long a, double x) { sink = a + bl(); return suse(x); }
__attribute__((noinline)) long l3(long a, double x) { sink = a; bv(); return use(x); }
__attribute__((noinline)) long l4(long a, double x) { sink = a; bv(); return use(x) + a; }
__attribute__((noinline)) long sy(long a, long b)
{
    sink = a;
    bv();
#if defined(__x86_64__)
    long r;
    __asm__ volatile("syscall" : "=a"(r) : "0"(1L), "S"(b) : "rcx", "r11", "memory");
    return r;
#else
    register long x0 __asm__("x0") = 1;
    register long x1 __asm__("x1") = b;
    register long x8 __asm__("x8") = 64;
    __asm__ volatile("svc #0" : "+r"(x0) : "r"(x1), "r"(x8) : "memory");
    return x0;
#endif
}
long call_all(long a, double x) { return l1(a, x) + l2(a, x) + l3(a, x) + l4(a, x) + sy(a, a); }
