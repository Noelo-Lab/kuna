/* Calls on SysV x86-64 and AAPCS64, which fill float and integer argument registers apart and list
 * the float registers first: each caller hands one of its own registers on untouched and loads the
 * other argument itself, so the register it hands on is in no op of its body.
 *
 * call_scale hands its double on in xmm0/d0 and loads the int; call_halve hands its int on in
 * edi/w0 and loads the double; call_put does what call_scale does as a tail jump; call_mix hands
 * its int on and loads the double for a callee that passes its double, unread, to an import no
 * table states. call_lerp, call_both and call_fwd are the controls: a float the caller hands on in
 * front of one it loads, both registers handed on, both loaded.
 *
 * Build (zig 0.16.0), for x86_64 and aarch64:
 *   zig cc -target <arch>-linux-gnu.2.38 -O2 -fPIC -shared -fno-sanitize=undefined \
 *          -Wl,-z,now -Wl,-S -o passthrough_regfiles_<arch>.so passthrough_regfiles.c */
extern double ext_scale(double);
extern long ext_count(long);
extern void ext_sink(double, int);

#define LOCAL __attribute__((noinline, visibility("hidden")))

LOCAL double scale(double x, int n) { return x * n; }
double call_scale(double x) { return scale(x, 7) + 1.0; }

LOCAL int halve(int a, double x) { return (int)(x / 2.0) + (int)ext_count(a); }
int call_halve(int a) { return halve(a, 9.0) + 2; }

LOCAL void put(double x, int n) { ext_sink(x * 2.0, n + 1); }
void call_put(double x) { put(x, 3); }

LOCAL int mix(int a, double x) { return a * 3 + (int)ext_scale(x); }
int call_mix(int a) { return mix(a, 2.5) + 1; }

LOCAL double lerp(double a, double b, int n) { return a + (b - a) * n; }
double call_lerp(double a) { return lerp(a, 4.0, 3) * 2.0; }

LOCAL double both(double x, int n) { return x * n + 1.0; }
double call_both(double x, int n) { return both(x, n) * 3.0; }

LOCAL long fwd(int a, long b) { return a + ext_count(b); }
long call_fwd(void) { return fwd(4, 40L) * 2; }
