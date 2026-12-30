/* x86_64-w64-mingw32-gcc 15 -O1 -ffreestanding -nostdlib -s -Wl,-e,start. A Windows x64 slot is one register of a pair:
 * wrap hands its first parameter on untouched, recovered in rcx, and scale takes it in xmm0. */
#define NI __attribute__((noinline))
volatile double s0;
volatile int s1, s2, ctr;
NI int scale(double x, int k, int n, int m) { s0 = x; s1 = k; s2 = m; return ctr; }
NI int wrap(double x, int m, int n) { if (ctr > 0) scale(x, 0x412, n, m); return ctr; }
int start(void) { return wrap(2.5, s1, s2) + 1; }
