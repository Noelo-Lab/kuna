/* kuna `looptest` fixture: counted pointer walks whose end gcc computes as
   &p[(unsigned long)(n - 1) + 1] after a guard on n.  release() logs each
   pointer it is handed in `order`.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -fno-inline -fno-tree-vectorize -o looptestwrap_gcc_O2_x86_64 looptestwrap.c  */
#include <stdio.h>

struct tri { long x, y, z; };

void *order[64];
int norder;

__attribute__((noinline, noipa)) void release(void *p)
{
    if (norder < 64)
        order[norder++] = p;
}

void fill(long *a, int n)
{
    for (int i = 0; i < n; i++)
        a[i] = 7;
}

void fillu(long *a, unsigned n)
{
    for (unsigned i = 0; i < n; i++)
        a[i] = 9;
}

void freeall(void **av, int n)
{
    if (!av)
        return;
    for (int i = 0; i < n; i++)
        release(av[i]);
    release(av);
}

void visit(struct tri *p, int n)
{
    for (int i = 0; i < n; i++, p++)
        release(p);
}

#ifndef LOOPTESTWRAP_NO_MAIN
int main(void)
{
    long a[8] = {0};
    void *v[4] = {a, a + 1, a + 2, a + 3};
    struct tri t[3];
    fill(a, 3);
    fillu(a + 4, 2u);
    freeall(v, 4);
    visit(t, 3);
    printf("%ld %ld %d\n", a[2], a[5], norder);
    return 0;
}
#endif
