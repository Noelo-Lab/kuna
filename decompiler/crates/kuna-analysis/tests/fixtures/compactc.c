/* kuna `compactc` fixture: locals with storage comments, a guard the
   structurer flips and returns it hoists, an indirect tail jump, and float
   bits read and written as an integer.  Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -fno-inline -o compactc_gcc_O2_x86_64 compactc.c  */
#include <stdio.h>
#include <stdlib.h>

int log_v[16];
int nlog;
int err_v;

__attribute__((noipa)) void sink(int v) { log_v[nlog++ & 15] = v; }
__attribute__((noipa)) int g(int v) { return v * 5 - 7; }
__attribute__((noipa)) int *errp(void) { return &err_v; }
__attribute__((noipa)) void p1(const char *s) { sink(s[0]); }
__attribute__((noipa)) void p2(const char *s) { sink(-s[0]); }
__attribute__((noipa)) void done(void) { sink(99); }

__attribute__((noipa)) unsigned int fbits(float f)
{
    union { float f; unsigned int u; } x;
    x.f = f;
    return (x.u >> 23) & 0xff;
}

__attribute__((noipa)) float mkf(unsigned int u)
{
    union { float f; unsigned int u; } x;
    x.u = (u & 0x7fffff) | 0x3f800000u;
    return x.f * 2.0f;
}

__attribute__((noipa)) int pick(int *p, int n)
{
    int r;
    if (p == 0) { r = g(n) * 3; sink(r); }
    else { r = *p + n; sink(r + 1); }
    return r;
}

__attribute__((noipa)) int classify(int c)
{
    if (c == 1) return 10;
    if (c == 7) return 3;
    int t = g(c);
    if (t < 0) return -1;
    sink(t);
    return t + c;
}

__attribute__((noipa)) void rd(const char *name)
{
    int *ep = errp();
    int e = *ep;
    if (e == 0) p1(name);
    else { *ep = e; p2(name); }
    done();
}

__attribute__((noipa)) void callp(void (**f)(void)) { (*f)(); }

static void (*hook)(void) = done;

int main(int argc, char **argv)
{
    int v = argc;
    printf("%u %g %d %d\n", fbits(1.5f * argc), mkf(argc), pick(argc > 1 ? &v : 0, argc), classify(argc));
    err_v = argc - 1;
    rd(argv[0]);
    callp(&hook);
    printf("%d %d\n", nlog, log_v[0]);
    return 0;
}
