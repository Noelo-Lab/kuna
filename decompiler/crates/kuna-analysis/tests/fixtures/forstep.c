/* kuna `forstep` fixture: counted loops whose step the compiler schedules
   ahead of the rest of the body. sink() logs its calls in `order`; each
   function returns a value the round trip compares.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -fno-inline -o forstep_gcc_O2_x86_64 forstep.c  */
#include <stdio.h>

long order[64];
int norder;

__attribute__((noipa)) void sink(long i, long v)
{
    if (norder < 64)
        order[norder++] = i * 1000 + v;
}

__attribute__((noipa)) int pick(long i)
{
    sink(i, -1);
    return i % 3 == 0;
}

/* The step runs before the masked part of the body. */
unsigned setbits(unsigned reg, unsigned speed, unsigned short mask)
{
    unsigned short i;
    for (i = 0; i < 16; i++) {
        if (!((1 << i) & mask))
            continue;
        reg &= ~(3u << (2 * i));
        reg |= speed << (2 * i);
    }
    return reg;
}

/* The counter lives in a callee-saved register; the step runs before the call. */
int backspace(int n)
{
    int i;
    for (i = 0; i < n; i++)
        sink(8, 0);
    return 0;
}

/* A pointer step ahead of a test and a call. */
long sumptr(const int *p, const int *end)
{
    long s = 0;
    for (; p != end; p++) {
        if (*p > 0)
            s += *p;
        sink(s, 1);
    }
    return s;
}

/* The body reads the stepped value. */
int readsnew(int *out, int n)
{
    int i = 0;
    while (i < n) {
        i++;
        out[i - 1] = i * 3;
        sink(i, 2);
    }
    return i;
}

/* A break after the step: the loop's value after the break is the stepped one. */
int stepexit(int n)
{
    int i = 0;
    while (i < n) {
        i++;
        if (pick(n))
            break;
        sink(0, 3);
    }
    return i;
}

/* Two counted loops, one inside the other. */
int grid(int n, int m)
{
    int i, j, c = 0;
    for (i = 0; i < n; i++)
        for (j = 0; j < m; j++) {
            if (pick(j))
                c++;
            sink(i, j);
        }
    return c;
}

#ifndef FORSTEP_NO_MAIN
int main(void)
{
    int buf[8];
    int a[5] = {3, -1, 4, 0, 5};
    printf("%u %d %ld %d %d %d\n", setbits(0x12345678, 2, 0x8421), backspace(3), sumptr(a, a + 5),
           readsnew(buf, 4), stepexit(5), grid(3, 4));
    return norder;
}
#endif
