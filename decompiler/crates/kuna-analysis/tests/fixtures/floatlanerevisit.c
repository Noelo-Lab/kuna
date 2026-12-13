/* Float callees whose 4-byte result a later heritage pass revisits over the 8-byte XMM0_Qa slot (main).
   clang 14.0.0 (Ubuntu 22.04): clang-14 -O2 -o floatlanerevisit_clang_O2 floatlanerevisit.c   (not stripped) */
#include <string.h>
volatile int calls;
volatile float vsink;
volatile unsigned int bsink;
volatile unsigned long long qsink;
volatile double dsink;
__attribute__((noinline)) float ff(float x) { calls++; return x * 1.5f + 0.25f; }
__attribute__((noinline)) float fneg(float x) { calls++; return -x; }
__attribute__((noinline)) float fpick(int i, float a) { calls++; return i ? a : 0.0f; }
__attribute__((noinline)) double fd(double x) { calls++; return x * 3.0; }
__attribute__((noinline)) void touch(void) { calls++; }
__attribute__((noinline)) float ftwo(float a, float b) { calls++; return a - b; }

/* (a) result used as float */
__attribute__((noinline)) float ca(float x) { float r = ff(x); return r * r + 1.0f; }
/* (b) result stored as bits */
__attribute__((noinline)) unsigned int cb(float x) { float r = ff(x); unsigned int u; memcpy(&u, &r, 4); bsink = u; return u ^ 1u; }
/* (b2) result stored as a 4-byte float then reread as 8 bytes of a union */
__attribute__((noinline)) unsigned long long cb8(float x) { union { float f[2]; unsigned long long q; } u; u.f[1] = 7.0f; u.f[0] = ff(x); qsink = u.q; return u.q; }
/* (c) result discarded while xmm0 is reused */
__attribute__((noinline)) float cc(float x, float y) { ff(x); return ff(y) * 2.0f; }
__attribute__((noinline)) double cc2(float x, double y) { ff(x); return fd(y) + 1.0; }
/* (d) passed straight to another float call */
__attribute__((noinline)) float cd(float x) { float r = ff(ff(x)); return r + 1.0f; }
__attribute__((noinline)) float cd2(float x) { float r = ftwo(ff(x), 2.0f); return r * 4.0f; }
/* (e) live across a second call */
__attribute__((noinline)) float ce(float x) { float r = ff(x); touch(); return r + 2.0f; }
__attribute__((noinline)) float ce2(float x, double y) { float r = ff(x); double d = fd(y); return r + (float)d; }
__attribute__((noinline)) double ce3(float x) { float r = fneg(x); touch(); dsink = r; return (double)r * 2.0; }
/* converted to double right after */
__attribute__((noinline)) double cf(float x) { return (double)ff(x) * 0.5; }
/* selects */
__attribute__((noinline)) float cg(int i, float x) { float r = fpick(i, x); vsink = r; return r < 0.0f ? -r : r; }

int main(int argc, char **argv) {
  float xs[] = { 0.0f, -0.0f, 1.0f, -2.5f, 1e-40f, 3.4e38f, __builtin_inff(), -__builtin_inff(), __builtin_nanf("") };
  unsigned long long acc = 0;
  for (unsigned i = 0; i < sizeof xs / sizeof xs[0]; i++) {
    float x = xs[i];
    union { float f; unsigned u; } a, c, d, e, g, d2, e2, cc_;
    union { double d; unsigned long long q; } c2, e3, f;
    a.f = ca(x); cc_.f = cc(x, x + 1.0f); c2.d = cc2(x, (double)x); d.f = cd(x); d2.f = cd2(x);
    e.f = ce(x); e2.f = ce2(x, (double)x); e3.d = ce3(x); f.d = cf(x); g.f = cg(argc + (int)i, x);
    unsigned b = cb(x); unsigned long long b8 = cb8(x);
    __builtin_printf("%u %08x %08x %016llx %08x %016llx %08x %08x %08x %08x %016llx %016llx %08x %016llx\n", i, a.u, b, b8, cc_.u, c2.q, d.u, d2.u, e.u, e2.u, e3.q, f.q, g.u, (unsigned long long)calls);
    acc += a.u;
  }
  return (int)(acc & 1);
}
