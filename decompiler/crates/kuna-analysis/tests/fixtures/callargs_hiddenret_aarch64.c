/* aarch64-linux-gnu-gcc 12 -O2 -fno-stack-protector -shared -fPIC -nostdlib -s
 * -Wl,-z,max-page-size=4096. fwd() and fwd1()
 * return the struct their own callee mk() writes through x8, which they leave untouched. */
#define NI __attribute__((noinline, noclone, noipa, visibility("hidden")))
typedef struct { long a, b, c; } S24;
extern volatile long g __attribute__((visibility("hidden"))); volatile long g;
NI S24 mk(int k, int m, int n) { S24 s; s.a = k; s.b = m; g += k; s.c = n; return s; }
NI S24 fwd(int k, int m, int n) { return mk(k, m, n); }
NI S24 fwd1(int k, int m, int n) { g++; return mk(k, m, n); }
long use(int c) { S24 s = fwd(c, 2, 3), t = fwd1(c, 5, 6); return s.a + t.b; }
