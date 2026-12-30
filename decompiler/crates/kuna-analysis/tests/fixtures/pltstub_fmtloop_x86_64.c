/* A shared object that calls its own export through its PLT stub, where the export's `printf`
 * format is found only by the decompile loop (`formatstring full`): `show` computes the format
 * pointer in its entry block, a string's address plus 2, and holds it across a branch, so neither
 * the call's own block nor a constant write reaching it gives the load-time resolver its value.
 * `call_show` calls `show` through `show@plt`.
 * Build (zig 0.16.0): zig cc -target x86_64-linux-gnu.2.38 -O2 -fPIC -shared -fsemantic-interposition \
 *            -fno-sanitize=undefined -Wl,-z,now -Wl,-S -o pltstub_fmtloop_x86_64.so pltstub_fmtloop_x86_64.c */
#include <stdio.h>

__attribute__((noinline)) void tick(void) { __asm__ volatile(""); }

volatile int gate;

__attribute__((noinline)) long side(const void *p) { return p != 0; }

__attribute__((noinline)) int show(const char *s)
{
    const char *f = "->%s\n";
    __asm__("" : "+r"(f));
    f += 2;
    if (gate)
        tick();
    int r = printf(f, s);
    return r + (int)side(s);
}

int call_show(const char *s) { return show(s) + 1; }
