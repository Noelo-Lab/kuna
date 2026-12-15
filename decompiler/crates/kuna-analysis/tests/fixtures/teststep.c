/* kuna `testsink step` fixture: loops whose latch tests the counter before
   stepping it. emit() logs its calls in `order`; each function returns a value
   the round trip compares.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -fno-inline -o teststep_gcc_O2_x86_64 teststep.c  */
#include <stdio.h>

long order[64];
int norder;
int ready_at = -1;

__attribute__((noipa)) void emit(long v)
{
    if (norder < 64)
        order[norder++] = v;
}

__attribute__((noipa)) int ready(void)
{
    return norder == ready_at;
}

/* sub $1; jae: the borrow of the decrement tests the count before the step. */
void bits(unsigned int c)
{
    int i;
    for (i = 31; i >= 0; i--)
        emit((c >> i) & 1);
}

/* cmp; lea -1; jne: the pointer is compared before it steps down. */
unsigned int qrm10(unsigned char *b)
{
    unsigned int rem = 0, tmp;
    int i;
    for (i = 7; i >= 0; i--) {
        tmp = rem * 256 + b[i];
        b[i] = tmp / 10;
        rem = tmp % 10;
    }
    return rem;
}

/* A count of n steps down to zero behind a guard. */
long drain(long *a, unsigned int n)
{
    long s = 0;
    while (n-- != 0)
        s = s * 3 + a[n];
    return s;
}

/* A poll with a timeout: the source tests the count before its step. */
int poll(int timeout)
{
    do {
        emit(timeout);
    } while (!ready() && timeout--);
    return timeout;
}

/* A wait with a timeout: the source tests the count inside the loop, before its step. */
int spin(int timeout)
{
    while (!ready())
        if (timeout-- == 0)
            return -1;
    return timeout;
}

#ifndef TESTSTEP_NO_MAIN
int main(void)
{
    unsigned char b[8] = {1, 2, 3, 4, 5, 6, 7, 8};
    long a[5] = {1, 2, 3, 4, 5};
    bits(0x12345678u);
    printf("%d %u %ld %d %d\n", norder, qrm10(b), drain(a, 5), poll(5), spin(3));
    return 0;
}
#endif
