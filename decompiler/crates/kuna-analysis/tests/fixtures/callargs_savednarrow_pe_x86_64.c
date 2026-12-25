/* x86_64-w64-mingw32-gcc 15 -O2 -ffreestanding -nostdlib -s -Wl,-e,start. cephes's cabs: the exponent it passes scale
 * in edx also goes into its frame for later. The callee states four bytes of the eight the call's rdx holds, and the
 * call printed `scale(x)`, with no warning. */
#define NI __attribute__((noinline))
int _fltused;
volatile double s0;
static NI double scale(double x, int e) {
    while (e > 0) { x += x; e--; }
    while (e < 0) { x *= 0.5; e++; }
    return x;
}
static NI double split(double x, int *e) {
    int n = 0;
    while (x >= 1.0) { x *= 0.5; n++; }
    *e = n;
    return x;
}
NI double length(double re, double im) {
    double x, y, b;
    int ex, ey, e;
    if (re == 0.0) return im;
    split(re, &ex);
    split(im, &ey);
    e = (ex + ey) >> 1;
    x = scale(re, -e);
    y = scale(im, -e);
    b = x * x + y * y;
    y = split(b, &ey);
    ex = e + ey;
    if (ex > 1024) return -1.0;
    if (ex < -1024) return 0.0;
    return scale(b, e);
}
int start(void) { return (int)length(s0, s0); }
