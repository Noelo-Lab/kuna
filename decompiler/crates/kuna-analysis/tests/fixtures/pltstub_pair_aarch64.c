/* A shared object whose export returns a two-register struct (x0:x1), called
 * through its own PLT stub. -z now makes the stub's GOT slot read-only.
 * Build (in rv2080-u2604-a64, gcc 15 cross): aarch64-linux-gnu-gcc -O2 -fPIC -shared \
 *     -Wl,-z,now -Wl,-z,max-page-size=4096 -Wl,-z,noseparate-code \
 *     -o pltstub_pair_aarch64.so pltstub_pair_aarch64.c && aarch64-linux-gnu-strip --strip-all pltstub_pair_aarch64.so */
#include <stdio.h>
struct pair { long a, b; };
__attribute__((noinline)) struct pair mkpair(long a, long b) { struct pair p = {a, b}; puts("pair"); return p; }
long use_pair(long x) { struct pair p = mkpair(x, x * 2); return p.a * p.b; }
