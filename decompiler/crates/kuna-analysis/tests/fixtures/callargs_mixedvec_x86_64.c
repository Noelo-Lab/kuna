/* gcc 12.2 -O2 -ffreestanding -fPIC -shared -nostdlib -s. mix takes a vector it hands back untouched between its
 * integers. usem passes its own on, and mix's recovered list has the double alone in xmm1: the vector of xmm0 is no
 * parameter it states. */
#define NI __attribute__((noinline, noclone))
typedef int i4 __attribute__((vector_size(16)));
static i4 h;
long k;
static NI i4 mix(long p, i4 a, double d, long q) { k += p + q + (long)d; return a + h; }
static NI i4 usem(long p, i4 a, double d) { return mix(p * 2, a, d + 1, p) + mix(p, h, 3.0, 9); }
int start(int c, i4 *v) { h = usem(c, *v, c); return h[1]; }
