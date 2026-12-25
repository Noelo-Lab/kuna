/* One source for five samples that call their own export through its PLT, or call printf
 * through its GOT slot.
 * Build (zig 0.16.0), each with -O2 -fPIC -shared -fno-sanitize=undefined -Wl,-S:
 *   pltstub_ibt_x86_64.so:      -target x86_64-linux-gnu.2.38 -Wl,-z,now -fcf-protection=full  (.plt.sec stubs)
 *   pltstub_bindnow_aarch64.so: -target aarch64-linux-gnu.2.38 -Wl,-z,now                      (AArch64 stubs)
 *   pltstub_lazy_x86_64.so:     -target x86_64-linux-gnu.2.38 -Wl,-z,lazy                      (writable slots)
 *   pltstub_lazy_aarch64.so:    -target aarch64-linux-gnu.2.38 -Wl,-z,lazy                     (writable slots)
 *   pltstub_noplt_aarch64.so:   -target aarch64-linux-gnu.2.38 -Wl,-z,now -fno-plt             (GOT calls) */
#include <stdio.h>
__attribute__((noinline)) int export_it(int x) { printf("exported %d\n", x); return x + 1; }
int call_it(int x) { return export_it(x) * 2; }
int tail_it(int x) { return export_it(x + 5); }
