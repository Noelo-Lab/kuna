/* clang -O2 variadic functions whose register save area starts at the stack pointer itself, so
 * the parity flag of `sub $0xd0,%rsp` is computed from the save area's address.
 * Build (zig 0.16.0):
 *   zig cc -target x86_64-linux-gnu.2.38 -O2 -fPIC -shared -fno-sanitize=undefined \
 *          -Wl,-z,now -Wl,-S -o varargsave_clangframe_x86_64.so varargsave_clangframe.c */
#include <stdarg.h>
extern void (*g_err)(const char *, const char *, va_list);
void errone(const char *module, const char *fmt, ...) {
    va_list ap;
    if (g_err) { va_start(ap, fmt); g_err(module, fmt, ap); va_end(ap); }
}
void note(const char *module, double v) { errone(module, "%f", v); }
