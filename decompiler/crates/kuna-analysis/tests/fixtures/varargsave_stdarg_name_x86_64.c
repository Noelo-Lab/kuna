/* varargsave_stdarg_name_x86_64: x86_64-linux-musl-gcc 14.2 -O2 -fno-inline -fno-stack-protector -w -nostdlib -static.
   A recovered function named va_start, which <stdarg.h> defines as a two-argument macro: the project
   header of an export with no folded va_start must not include that header, or this function's
   one-parameter definition fails to compile. */
int va_start(int flag) { return flag + 1; }
int caller(int n) { return va_start(n) * 2; }
void _start(void) { caller(1); }
