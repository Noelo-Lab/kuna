/* A callee whose double reaches only the variadic tail of snprintf, which counts it in al
 * (`mov $1,%eax`): dtostr's `v` is a parameter its callers pass, not a tail value they may
 * leave unset. dump hands its own double on untouched and loads the rest.
 * Build (zig 0.16.0), for x86_64 (AArch64 passes no float to snprintf's tail here):
 *   zig cc -target <arch>-linux-gnu.2.38 -O2 -fPIC -shared -fno-sanitize=undefined \
 *          -Wl,-z,now -Wl,-S -o passthrough_floattail_<arch>.so passthrough_floattail.c */
#include <stdio.h>

__attribute__((noinline, visibility("hidden"))) int dtostr(char *buf, long n, double v, int prec) {
    return snprintf(buf, n, "%.17g", v) + prec;
}

int dump(double v, char *buf) { return dtostr(buf, 100, v, 3); }
