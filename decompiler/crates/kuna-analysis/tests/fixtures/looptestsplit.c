/* kuna `looptest` fixture: loop guards gcc folds into a short-circuit
   condition, `if (p && *p) { do ... }`.  use() logs each value it sees.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -fno-inline -fno-tree-vectorize -o looptestsplit_gcc_O2_x86_64 looptestsplit.c  */
#include <stdio.h>

const char **names_a, **names_b, **names_c;
long seen[64];
int nseen;

__attribute__((noinline, noipa)) void use(long v)
{
    if (nseen < 64)
        seen[nseen++] = v;
}

void walk_all(void)
{
    if (names_a)
        for (int i = 0; names_a[i]; i++)
            use((long)names_a[i]);
    if (names_b)
        for (int i = 0; names_b[i]; i++)
            use((long)names_b[i] + 1);
    if (names_c)
        for (int i = 0; names_c[i]; i++)
            use((long)names_c[i] + 2);
}

long sum_list(const long *p, long n)
{
    long s = 0;
    if (p)
        for (long i = 0; i < n; i++)
            s += p[i];
    return s;
}

void tail_walk(const char **v, int k)
{
    if (k < 0 || !v)
        return;
    for (int i = 0; v[i]; i++)
        use((long)v[i] * k);
}

#ifndef LOOPTESTSPLIT_NO_MAIN
int main(void)
{
    static const char *a[] = {"x", "y", 0};
    long l[3] = {1, 2, 3};
    names_a = a;
    walk_all();
    tail_walk(a, 2);
    printf("%d %ld\n", nseen, sum_list(l, 3));
    return 0;
}
#endif
