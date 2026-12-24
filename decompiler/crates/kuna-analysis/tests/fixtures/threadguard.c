/* kuna `threadguard` fixture: list walks gcc rotates behind a `p != NULL`
   guard whose skip edge it threads past the test after the loop (the test is
   decided when the loop is skipped).  fail() logs its argument in `seen`.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -fno-inline -fno-tree-vectorize -o threadguard_gcc_O2_x86_64 threadguard.c  */
#include <stdio.h>

struct node { struct node *next; int v; };
const char *seen[8];
int nseen;

__attribute__((noinline, noipa)) void fail(const char *m)
{
    if (nseen < 8)
        seen[nseen++] = m;
}

int list_sum(struct node *p)
{
    int s = 0;
    for (; p; p = p->next)
        s += p->v;
    if (s == 0)
        fail("empty");
    return s;
}

int list_neg(struct node *p)
{
    int c = 0;
    for (; p; p = p->next)
        if (p->v < 0)
            c++;
    if (c == 0)
        fail("none");
    return c;
}

int list_len(struct node *p)
{
    int n = 0;
    while (p) {
        n++;
        p = p->next;
    }
    if (n > 10)
        n = 10;
    return n;
}

int list_max(struct node *p)
{
    int m = -1;
    for (; p; p = p->next)
        if (p->v > m)
            m = p->v;
    if (m < 0)
        return 0;
    return m;
}

int list_find(struct node *p, int key)
{
    int i = 0;
    for (; p; p = p->next, i++)
        if (p->v == key)
            return i;
    if (i > 3)
        fail("long");
    return -1;
}

#ifndef THREADGUARD_NO_MAIN
int main(void)
{
    static struct node ns[12];
    static const int v[12] = {3, -1, 0, 7, -5, 2, 9, -8, 4, 1, 6, -2};
    for (int len = 0; len <= 12; len++) {
        for (int i = 0; i < len; i++) {
            ns[i].v = v[i];
            ns[i].next = i + 1 < len ? &ns[i + 1] : 0;
        }
        struct node *p = len ? &ns[0] : 0;
        printf("%d %d %d %d %d %d\n", list_sum(p), list_neg(p), list_len(p), list_max(p), list_find(p, 4),
               list_find(p, 100));
    }
    printf("%d\n", nseen);
    return 0;
}
#endif
