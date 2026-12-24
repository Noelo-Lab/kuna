/* gcc 11 -O0 -fPIC -fcf-protection=none -fno-stack-protector -nostdlib -shared -s -Wl,--build-id=none. -O0 loads tally's
 * first double with movq into the whole xmm0, and al counts it. */
#include <stdarg.h>
#define NI __attribute__((noinline))
volatile long sink[4];
extern double gd1, gd2;
extern float gf;
extern long gl;
static NI int tally(int n, long k, ...) {
    va_list ap;
    double d = 0;
    va_start(ap, k);
    while (n-- > 0)
        d += va_arg(ap, double);
    va_end(ap);
    sink[0] = k;
    return (int)d;
}
static NI void keep(float f) { *(volatile float *)&sink[1] = f; }
int caller(void) {
    int r = tally(2, gl, gd1, gd2);
    keep(gf);
    return r;
}
