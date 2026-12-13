/* kuna `looptest` fixture: loops whose skip path delivers the value the loop
   overwrites (`int r = K; while (c) r = f(); return r;`).  gcc rotates them into
   `if (!c) return K; do r = f(); while (c); return r;`, or gives the skip path
   its own copy of the code after the loop.  step() and twice() log each call
   in `order`; step() sets `done` after `limit` calls.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -fno-inline -fno-tree-vectorize -o loopinit_gcc_O2_x86_64 loopinit.c  */
#include <stdio.h>

struct node { struct node *next; long v; };

int done;
int limit;
long order[64];
int norder;

__attribute__((noinline, noipa)) int step(void)
{
    if (norder < 64)
        order[norder] = norder;
    norder++;
    if (norder >= limit)
        done = 1;
    return norder * 10;
}

__attribute__((noinline, noipa)) long twice(long v)
{
    if (norder < 64)
        order[norder++] = v;
    return v * 2;
}

int charloop(void)
{
    int eof = 1;
    while (done == 0)
        eof = step();
    return eof;
}

long lastcall(long k)
{
    long r = k;
    while (done == 0)
        r = step();
    return r;
}

long lasttwice(struct node *p, long *out)
{
    long last = 0;
    long n = 0;
    while (p) {
        last = twice(p->v);
        n++;
        p = p->next;
    }
    *out = n;
    return last;
}

int stepsum(void)
{
    int s = 1;
    while (done == 0)
        s += step();
    return s;
}

#ifndef LOOPINIT_NO_MAIN
int main(void)
{
    struct node c = {0, 3}, b = {&c, 2}, a = {&b, 1};
    long out[2];
    limit = 3;
    printf("%d ", charloop());
    done = 0;
    printf("%ld ", lastcall(5));
    printf("%ld ", lasttwice(&a, out));
    printf("%ld ", out[0]);
    done = 0;
    printf("%d %d\n", stepsum(), norder);
    return 0;
}
#endif
