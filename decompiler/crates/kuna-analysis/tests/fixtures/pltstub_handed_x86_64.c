/* A shared object that calls its own export through its PLT stub, where the export hands an
 * argument register on unread: `mix` uses its `int` itself and passes its `double`, still in
 * XMM0, to `ext_scale`, an import no table states.
 * Build (zig 0.16.0): zig cc -target x86_64-linux-gnu.2.38 -O2 -fPIC -shared -fsemantic-interposition \
 *            -fno-sanitize=undefined -Wl,-z,now -Wl,-S -o pltstub_handed_x86_64.so pltstub_handed_x86_64.c */
extern double ext_scale(double);

__attribute__((noinline)) int mix(int a, double x) { return a * 3 + (int)ext_scale(x); }

int call_mix(int a) { return mix(a, 2.5) + 1; }
