/* x86_64-w64-mingw32-gcc 15 -O2 -ffreestanding -nostdlib -s -Wl,-e,start. cephes's struve: both doubles of why go
 * back into xmm0 and xmm1 from the registers they were kept in, xmm0 behind the call of leaf that wrote it. */
#define NI __attribute__((noinline))
int _fltused;
volatile double s0;
volatile int ctr;
double table[4];
static NI double leaf(double x) { s0 = x; return s0 * s0; }
static NI double whole(int n, double x) { return n > 3 ? x * table[n & 3] : leaf(x) + n; }
static NI double jay(double v, double x) { return leaf(x) * v + leaf(v); }
static NI double why(double v, double x) {
    double y, t;
    if (v == leaf(v)) return whole((int)v, x);
    t = table[1] * v;
    y = (leaf(t) * jay(v, x) - jay(-v, x)) / leaf(t + 1);
    return y;
}
NI double both(double v, double x) {
    double y, g, h, t;
    y = leaf(v);
    if (v < 0 && v - y == 0.5) return jay(-v, x);
    t = leaf(x);
    if (t < 30) h = jay(v + 1.5, x * x);
    else h = jay(t, y);
    g = leaf(v - 1.0);
    if (y < h) return h * g / (t * leaf(v + 1.5));
    return why(v, x) + h * g / (t * leaf(v + 0.5));
}
int start(void) { return (int)both(s0, s0) + ctr; }
