/* clang --target=aarch64-linux-gnu 14 -O1 -ffreestanding -fno-stack-protector -static -nostdlib -fuse-ld=lld -s. take()
 * saves x2-x7 for va_arg, which reads the slot of x2 as a double too. */
#include <stdarg.h>
#define NI __attribute__((noinline))
volatile int si;
volatile double sd;
NI unsigned take(unsigned k, const char *f, ...) {
    va_list ap;
    if (si > 3)
        si = k;
    va_start(ap, f);
    for (; *f; f++) {
        if (*f == 'd')
            sd += va_arg(ap, double);
        else
            si += va_arg(ap, int);
    }
    va_end(ap);
    return si + 1u;
}
NI int first(unsigned k, int v) { return take(k, "ii", 2021, v + 7) + 1; }
void _start(void) { sd = first(1, 2) + take(4, "id", 2051, 2.5); }
