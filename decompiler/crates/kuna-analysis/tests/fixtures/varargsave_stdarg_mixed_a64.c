/* varargsave_stdarg_mixed_a64: aarch64-linux-musl-gcc 14.2 -O2 -fno-inline -fno-stack-protector -w -nostdlib -static.
   A variadic function whose prologue would fold, beside an unrelated one-parameter function named va_start,
   which <stdarg.h> defines as a two-argument macro: the export holds a stdarg name, so no fold happens, the
   project header leaves the header out, and the function compiles. */
#include <stdarg.h>
volatile int seen;
__attribute__((noipa)) int vsink(int tag, const char *fmt, va_list ap) { seen = tag; return tag + fmt[0]; }
int report(int tag, const char *fmt, ...) { va_list ap; va_start(ap, fmt); int r = vsink(tag, fmt, ap); va_end(ap); return r; }
#undef va_start
int va_start(int flag) { return flag + 1; }
void _start(void) { report(1, "x", 42L); va_start(2); }
