/* gcc 12.2 -O1 -ffreestanding -fPIC -shared -nostdlib -s. forward hands its double on untouched, so its recovered list has the two
 * integers alone. The constant call sets up for it is the double leaf reads. */
#define NI __attribute__((noinline))
long g[8];
double d;
static NI double leaf(double x) { if (g[5] > 3) d = x; return d; }
static NI int forward(int a, double x, int b) { leaf(x); g[a & 7]++; return b * 3; }
int call(int k) { return forward(k, 2.5, 7) + 1; }
