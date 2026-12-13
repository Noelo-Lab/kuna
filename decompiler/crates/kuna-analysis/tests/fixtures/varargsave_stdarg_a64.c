/* varargsave_stdarg_a64: aarch64-linux-musl-gcc 14.2 -O2 -fno-inline -fno-stack-protector -w -nostdlib -static.
   A folded AArch64 variadic function prints va_start(*(va_list *)..., last), which names va_list, so
   the project header includes <stdarg.h> for this export (and not for varargsave_stdarg_name_x86_64's). */
#include <stdarg.h>
volatile int seen;
__attribute__((noipa)) int vsink(int tag, const char *fmt, va_list ap) { seen = tag; return tag + fmt[0]; }
int report(int tag, const char *fmt, ...) { va_list ap; va_start(ap, fmt); int r = vsink(tag, fmt, ap); va_end(ap); return r; }
void _start(void) { report(1, "x", 42L); }
