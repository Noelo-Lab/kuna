/* System V variadic functions whose recovered named list may lack named
 * parameters, and calls whose arguments past that list could take a named
 * one's place:
 *   eset(e, line, col, pos, code, msg, ...) hands its six named integers on
 *   unread, so it prints (...): a call's double would print in front of them;
 *   vfd(double d, int n, ...) never reads n, so it prints (double a0,...): a
 *   call's variadic double would print in n's place;
 *   logw(lvl, fmt, ...) hands both named registers on.
 * Build (zig 0.16.0):
 *   zig cc -target x86_64-linux-gnu.2.38 -O2 -fPIC -shared -fno-sanitize=undefined \
 *          -Wl,-z,now -Wl,-S -o varargsave_gap_x86_64.so varargsave_gap.c */
#include <stdarg.h>
#define H __attribute__((visibility("hidden"), noinline))
struct err { long line, col, pos; int code; const char *msg; long first; };
/* the v-functions read what they are handed */
H void vlog(int lvl, const char *fmt, va_list ap) { extern volatile long sink; sink = lvl + (long)fmt + va_arg(ap, long); }
H void vset(struct err *e, int line, int col, long pos, int code, const char *msg, va_list ap) {
  e->line = line; e->col = col; e->pos = pos; e->code = code; e->msg = msg; e->first = va_arg(ap, long);
}
H void vsinkd(double d, va_list ap) { extern volatile double dsink; dsink = d + va_arg(ap, double); }
/* (a) printf-like wrappers that hand their named registers on unchanged */
H void logw(int lvl, const char *fmt, ...) { va_list ap; va_start(ap, fmt); vlog(lvl, fmt, ap); va_end(ap); }
H void eset(struct err *e, int line, int col, long pos, int code, const char *msg, ...) {
  va_list ap; va_start(ap, msg); vset(e, line, col, pos, code, msg, ap); va_end(ap);
}
/* (b) a named double it reads and a named int it never reads */
H void vfd(double d, int n, ...) { va_list ap; va_start(ap, n); vsinkd(d * 2.0, ap); va_end(ap); }
volatile long sink; volatile double dsink;
long calla_d(void) { logw(1, "%f", 2.5); return 0; }
long calla_i(void) { logw(1, "%d", 7); return 0; }
long calle_d(struct err *e) { eset(e, 1, 2, 3, 4, "%f", 2.5); return 0; }
long callb(void) { vfd(1.0, 5, 2.5); return 0; }
long callb_i(void) { vfd(1.0, 5, 9L); return 0; }
long calle_i(struct err *e) { eset(e, 1, 2, 3, 4, "%d", 7L); return 0; }
