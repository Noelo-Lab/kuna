/* kuna `looptest` fixture: guarded loops whose bound the body reloads after a
   call (the call may change it) and that use the reloaded value after the
   loop, so the guard and the loop test one variable.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -fno-inline -fno-tree-vectorize -o looptestbody_gcc_O2_x86_64 looptestbody.c  */
struct list {
    int n;
    long *v;
};

__attribute__((noipa)) int same(long a, long b)
{
    return a == b;
}

int append_unique(struct list *l, long x)
{
    for (int i = 0; i < l->n; i++)
        if (same(l->v[i], x))
            return 0;
    l->v[l->n++] = x;
    return 1;
}

int index_of(struct list *l, long x)
{
    int i;
    for (i = 0; i < l->n; i++)
        if (same(l->v[i], x))
            return i;
    return -1 - l->n;
}

#ifndef LOOPTESTBODY_NO_MAIN
int main(void)
{
    long v[4] = {3, 1, 4, 0};
    struct list l = {3, v};
    return append_unique(&l, 9) + index_of(&l, 4);
}
#endif
