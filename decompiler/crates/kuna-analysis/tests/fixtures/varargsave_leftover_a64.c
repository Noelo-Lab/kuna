/* varargsave_leftover_a64: aarch64-linux-musl-gcc 14.2 -O2 -fno-inline -fno-stack-protector -w -nostdlib -static.
   Each leftN function starts a va_list after an early branch and hands it to a callee; gcc leaves the
   stored __vr_top (and __gr_top) in x3 (x4) above the list in x2, a leftover and no argument.
   leftdirect: the callee lhd has an arity-sound recovered prototype with no parameter there and never
   reads x3, so the fold is proven and prints va_start.
   leftindirect: a call through a pointer, nothing proves the register, the fold is refused.
   leftreads: lhd4 reads x3, the fold is refused.
   leftvariadic: lhv is variadic and its register save stores x3, the fold is refused. */
#include <stdarg.h>
typedef int (*H)(const char *, const char *, va_list);
H handler;
__attribute__((noipa)) static int lhd(const char *m, const char *f, va_list ap) { return m[0] + f[0] + va_arg(ap, int); }
__attribute__((noipa)) static int lhd4(const char *m, const char *f, va_list ap, long top) { return m[0] + f[0] + ((long *)top)[-1]; }
__attribute__((noipa)) static int lhv(const char *m, const char *f, ...) { va_list ap; va_start(ap, f); int r = m[0] + f[0]; for (int i = 0; i < m[1]; i++) r += va_arg(ap, int); va_end(ap); return r; }
int leftdirect(void *tif, const char *m, const char *f, ...) {
  va_list ap; int r = 0;
  if (tif) { va_start(ap, f); r = lhd(m, f, ap); va_end(ap); }
  return r;
}
int leftindirect(void *tif, const char *m, const char *f, ...) {
  va_list ap; int r = 0;
  if (tif) { va_start(ap, f); r = handler(m, f, ap); va_end(ap); }
  return r;
}
int leftreads(void *tif, const char *m, const char *f, ...) {
  va_list ap; int r = 0;
  if (tif) { va_start(ap, f); r = ((int (*)())lhd4)(m, f, ap); va_end(ap); }
  return r;
}
int leftvariadic(void *tif, const char *m, const char *f, ...) {
  va_list ap; int r = 0;
  if (tif) { va_start(ap, f); r = ((int (*)())lhv)(m, f, ap); va_end(ap); }
  return r;
}
void _start(void) { leftdirect(0,0,0); leftindirect(0,0,0); leftreads(0,0,0); leftvariadic(0,0,0); }
