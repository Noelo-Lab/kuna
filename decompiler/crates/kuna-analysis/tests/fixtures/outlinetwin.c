/* kuna `outline report` fixture (issue #1972).  clamp_mix is a static helper
   that gcc inlines at four call sites (site_a..site_d) and also keeps out of
   line, because its address is taken.  The scheduler interleaves one caller
   instruction into site_b's and site_c's copies and three into site_d's.
   ctl1..ctl4 are four unrelated bodies of about the same size, kept out of
   line, that no other function copies.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -o outlinetwin_gcc_O2_x86_64 outlinetwin.c  */

struct rec { int v, lo, hi, out; };

extern int ext(int);
extern void sink(int);

static int clamp_mix(int v, int lo, int hi)
{
    int t = v * 7 + 3;
    if (t < lo)
        t = lo;
    if (t > hi)
        t = hi;
    return (t ^ (t >> 3)) - lo;
}

int (*volatile mixer)(int, int, int) = clamp_mix;

int site_a(int v, int lo, int hi)
{
    return clamp_mix(v, lo, hi) * 3;
}

void site_b(struct rec *r)
{
    r->out = clamp_mix(r->v, r->lo, r->hi);
}

int site_c(const int *a, int n, int lo, int hi)
{
    int s = 0;
    for (int i = 0; i < n; i++)
        s += clamp_mix(a[i], lo, hi);
    return s;
}

void site_d(int x, int y)
{
    int lo = ext(x);
    int r = clamp_mix(y, lo, x);
    sink(r);
    sink(lo);
}

__attribute__((noinline)) int ctl1(int a, int b, int c)
{
    int t = (a + b) * 5;
    if (t > c)
        t -= c;
    return t | (b << 2);
}

__attribute__((noinline)) int ctl2(int a, int b, int c)
{
    unsigned u = (unsigned)a >> 4;
    if (b & 1)
        u ^= c;
    return (int)(u * 9u) + b;
}

__attribute__((noinline)) int ctl3(int a, int b, int c)
{
    int m = a < b ? a : b;
    m = m < c ? m : c;
    return m * m - (a & 15);
}

__attribute__((noinline)) int ctl4(int a, int b, int c)
{
    int s = a - b - c;
    if (s < 0)
        s = -s;
    return (s >> 1) + 11;
}

int ctl_user(int a, int b, int c)
{
    return ctl1(a, b, c) + ctl2(b, c, a) + ctl3(c, a, b) + ctl4(a, c, b);
}

int ext(int x) { return x * 2 + 1; }
void sink(int x) { mixer(x, x, x); }

int main(int argc, char **argv)
{
    struct rec r = { argc, 1, 50, 0 };
    int a[4] = { argc, 2, 3, 4 };
    site_b(&r);
    site_d(argc, 3);
    return site_a(argc, 0, 9) + r.out + site_c(a, 4, 0, 99) + ctl_user(argc, 2, 3);
}
