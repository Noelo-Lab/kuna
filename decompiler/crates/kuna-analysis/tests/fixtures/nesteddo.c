/* kuna `loopexitcond` retry fixture: do loops whose one call is retried while
   its result is either of two codes. poll2() hands out the values of `seq`
   and logs each call in `order`.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O0 -fno-inline -o nesteddo_gcc_O0_x86_64 nesteddo.c
     gcc -O2 -fno-inline -fno-ipa-ra -fno-stack-protector -o nesteddo_gcc_O2_x86_64 nesteddo.c  */
#include <stdio.h>

int order[64];
int norder;
const int *seq;
int seen;

__attribute__((noinline)) int poll2(int k)
{
    if (norder < 64)
        order[norder++] = k;
    return *seq++;
}

/* Retried while the result is either code. */
int retry(int k)
{
    int r;
    do
        r = poll2(k);
    while (r == -11 || r == -4);
    return r;
}

/* The second test compares the result with a variable: no fold. */
int retry_upto(int k, int e)
{
    int r;
    do
        r = poll2(k);
    while (r == -11 || r == e);
    return r;
}

/* The inner loop's body prints two statements: no fold. */
int retry_count(int k)
{
    int r;
    do {
        seen++;
        r = poll2(k);
    } while (r == -11 || r == -4);
    return r;
}

#ifndef NESTEDDO_NO_MAIN
int main(void)
{
    static const int s[] = {-11, -4, 3, -4, -11, 7, -11, 2, 5, -4, 6};
    int r;
    seq = s;
    r = retry(1);
    printf("%d\n", r);
    r = retry(2);
    printf("%d\n", r);
    r = retry_upto(3, 2);
    printf("%d\n", r);
    r = retry_count(4);
    printf("%d %d\n", r, seen);
    return 0;
}
#endif
