/* A double one call returns, handed straight to the next call in the register it came back in:
 * get_fixed calls strtod and passes its result in xmm0 (d0) to fixed with no move between.
 * Build (zig 0.16.0), for x86_64 and aarch64:
 *   zig cc -target <arch>-linux-gnu.2.38 -O2 -fPIC -shared -fno-sanitize=undefined \
 *          -Wl,-z,now -Wl,-S -o passthrough_handedresult_<arch>.so passthrough_handedresult.c */
#include <stdlib.h>

extern void note(const char *);

__attribute__((noinline, visibility("hidden"))) int fixed(void *p, double v, const char *what) {
    if (v > 1e9) {
        note(what);
        return 0;
    }
    return (int)(v * 100000.0) + (p != 0);
}

int get_fixed(void *p, const char *s) { return fixed(p, strtod(s, 0), "width"); }
