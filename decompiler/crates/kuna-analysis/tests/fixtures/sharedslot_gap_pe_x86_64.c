/* A call whose second argument stays where the caller received it, in xmm1, while the caller
 * computes in the vector register beside the third (kuna_sharedslot.rs).
 *
 *   clang --target=x86_64-w64-windows-gnu -O2 -fno-asynchronous-unwind-tables -c \
 *     sharedslot_gap_pe_x86_64.c -o sharedslot_gap_pe_x86_64.obj
 */
volatile int count;
volatile float scale;
volatile double sum;

__attribute__((noinline)) void take4(int n, double x, int *p, int m)
{
    sum = sum * x;
    p[0] += n;
    p[1] += m;
    count = n;
}

/* sets ecx, computes in xmm0 and xmm2, and hands on xmm1, r8 and r9 */
void gapped(int n, double x, int *p, int m, float *q)
{
    sum = sum * 2.0 + scale;
    scale = q[0] * scale + q[1] * q[2];
    take4(3, x, p, m);
    count = 5;
}

/* the same with nothing set in front of xmm1 */
void whole(int n, double x, int *p, int m, float *q)
{
    scale = q[0] * scale + q[1] * q[2];
    take4(n, x, p, m);
    count = 5;
}
