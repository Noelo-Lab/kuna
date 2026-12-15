/* kuna `looptest` fixture: counted walks whose end gcc computes as
   &p[(unsigned long)(n - 1) * k + k] or &p[(unsigned long)(n - 1) + 1] behind
   a guard on n that the printed bound only matches scaled or recast.
   release() logs each pointer it is handed in `order`.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -fno-inline -fno-tree-vectorize -o looptestcount_gcc_O2_x86_64 looptestcount.c  */
#include <stdio.h>

struct sess { int used; int id; int chan[56]; };
struct pair { short a, b, c; };

void *order[64];
int norder;
int total;
struct sess *sessions;
int nsessions;

__attribute__((noinline, noipa)) void release(void *p)
{
    if (norder < 64)
        order[norder++] = p;
}

struct sess *find(int id)
{
    for (int i = 0; i < nsessions; i++)
        if (sessions[i].used && sessions[i].id == id)
            return &sessions[i];
    return 0;
}

void tally(struct sess *s, int n)
{
    for (int i = 0; i < n; i++)
        if (s[i].used)
            release(&s[i]);
}

void sum(struct pair *p, int n)
{
    for (int i = 0; i < n; i++)
        total += p[i].a + p[i].c;
}

void clear(void **a, unsigned n)
{
    for (unsigned i = 0; i < n; i++) {
        release(a[i]);
        a[i] = 0;
    }
}

#ifndef LOOPTESTCOUNT_NO_MAIN
int main(void)
{
    static struct sess s[3] = {{1, 4}, {0, 5}, {1, 6}};
    struct pair p[3] = {{1, 2, 3}, {4, 5, 6}, {7, 8, 9}};
    void *v[3] = {s, s + 1, p};
    sessions = s;
    nsessions = 3;
    tally(s, 3);
    sum(p, 3);
    clear(v, 3);
    printf("%d %d %d\n", find(6) == &s[2], total, norder);
    return 0;
}
#endif
