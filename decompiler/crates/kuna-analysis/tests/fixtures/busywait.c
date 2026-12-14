/* kuna `loopexitcond` busy-wait fixture: loops whose whole body is one call
   the bottom test reads. poll2() hands out the values of `seq` and logs each
   call in `order`; flag() is poll2() seen as a truth value.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -fno-inline -fno-ipa-ra -fno-stack-protector -o busywait_gcc_O2_x86_64 busywait.c  */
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

__attribute__((noinline)) int flag(int k)
{
    return poll2(k + 100) > 0;
}

/* The result is read only by the test. */
void wait_ready(int k)
{
    while (poll2(k) != 1)
        ;
}

int *held;

__attribute__((noinline)) void open2(int *fd)
{
    *fd = 6 + norder;
    held = fd;
}

/* The argument is read out of a local the callee may change. */
int drain(void)
{
    int fd;
    open2(&fd);
    while (poll2(fd) > 0)
        ;
    return norder;
}

/* As drain, but the test compares the result with a variable: no fold. */
int drain_upto(int lim)
{
    int fd;
    open2(&fd);
    while (poll2(fd) != lim)
        ;
    return norder;
}

/* The result is returned after the loop. */
int wait_value(int k)
{
    int v;
    while ((v = poll2(k)) < 0)
        ;
    return v;
}

/* The test is the call's truth value. */
void wait_flag(int k)
{
    while (!flag(k))
        ;
}

/* The test compares the result with a variable: no fold. */
int wait_upto(int k, int lim)
{
    while (poll2(k) != lim)
        ;
    return lim;
}

/* The body prints a second statement: no fold. */
int wait_count(int k)
{
    int v;
    do {
        seen++;
        v = poll2(k);
    } while (v < 0);
    return v;
}

#ifndef BUSYWAIT_NO_MAIN
int main(void)
{
    static const int s[] = {-1, 0, 2, 1, -3, 7, 0, 0, 5, 4, -2, 9, 3, 0, 2, 8};
    int r;
    seq = s;
    wait_ready(1);
    r = wait_value(2);
    printf("%d\n", r);
    wait_flag(3);
    r = wait_upto(4, 4);
    printf("%d\n", r);
    r = wait_count(5);
    printf("%d\n", r);
    r = drain();
    printf("%d\n", r);
    r = drain_upto(8);
    printf("%d %d\n", r, (int)(seq - s));
    return 0;
}
#endif
