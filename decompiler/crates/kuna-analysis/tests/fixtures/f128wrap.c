/* A _Float128 passed and returned in xmm0 through a wrapper, as glibc's expf128 calls __expf128_finite.
   gcc 11.4 (Ubuntu 22.04): gcc -O2 -fno-optimize-sibling-calls -o f128wrap_gcc_O2 f128wrap.c   (not stripped) */
#define NI __attribute__((noinline))
volatile int err;
NI __float128 fin(__float128 x) { return x * x + 1; }
NI __float128 wrap(__float128 x) { __float128 r = fin(x); if (r > 100) err = 34; return r; }
NI __float128 twice(__float128 x) { return fin(x) + fin(x + 1); }
int main(int argc, char **argv) { __float128 v = wrap(argc) + twice(argc); return (int)v; }
