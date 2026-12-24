/* aarch64-linux-gnu-gcc 12 -O2 -fno-stack-protector -shared -fPIC -nostdlib -s
 * -Wl,-z,max-page-size=4096. use() calls the variadic get_field() through its PLT stub, which
 * hands on every argument register, the pointers past the named two as well. */
#include <stdarg.h>
#define NI __attribute__((noinline, noclone, noipa))
extern volatile int g __attribute__((visibility("hidden"))); volatile int g;
NI __attribute__((visibility("hidden"))) int vget_field(int *t, unsigned tag, va_list ap) {
  if (tag > 9) return 0;
  *va_arg(ap, int *) = t[tag];
  if (g) *va_arg(ap, int *) = t[tag + 1];
  return 1;
}
int get_field(int *t, unsigned tag, ...) {
  va_list ap; int r;
  va_start(ap, tag); r = vget_field(t, tag, ap); va_end(ap);
  return r;
}
int use(int *t) { int a = 0, b = 0; get_field(t, 3, &a, &b); return a + b; }
