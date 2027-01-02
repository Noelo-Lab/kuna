/* structstale fixture: callers whose C rests on a changed return type (x86-64).
 *
 * `structmerge flow` gives `node_new` and `rec_new` a record for a return type.
 * `node_new`'s callers read two different records of its result, so none of them
 * learns from it, but `node_body` and `node_nth` index the result as the `int *`
 * it was. `rec_ensure` takes what `rec_new` returns, so its own return follows,
 * and `rec_second` and `rec_tail` index that one.
 *
 * Build (symbols kept, no DWARF):
 *   gcc -O0 -fno-stack-protector -fcf-protection=none \
 *       -o structstale_x86_64 structstale_x86_64.c
 */
#include <stdio.h>
#include <stdlib.h>
struct point { int tag; short kind; short w; long x; };
struct text { int tag; short kind; int n; int m; };
struct rec { int id; short a; short b; long z; };
long made;
void *node_new(size_t n, int tag)
{
    int *p = NULL;
    if (n <= 4096) {
        p = calloc(1, n);
        if (p) {
            made++;
            p[0] = tag;
            ((short *)p)[2] = 3;
        }
    }
    return p;
}
long put_point(long x)
{
    struct point *p = node_new(sizeof *p, 1);
    p->w = x;
    p->x = x * 2;
    return p->tag + p->x;
}
long put_text(char *s)
{
    struct text *t = node_new(sizeof *t, 2);
    t->n = s[0];
    t->m = s[1];
    return t->tag + t->kind + t->n + t->m;
}
int *node_body(long n) { return (int *)node_new(n + 16, 3) + 2; }
long node_nth(long i) { return ((int *)node_new(64, 9))[i & 7]; }
struct rec *rec_new(int x)
{
    struct rec *r = NULL;
    if (x >= 0) {
        r = malloc(sizeof *r);
        if (r) {
            made++;
            r->id = x;
            r->a = x + 1;
            r->b = x * 2;
            r->z = x * 3L;
        }
    }
    return r;
}
struct rec *rec_ensure(struct rec **at, int x)
{
    struct rec *r = *at;
    if (!r)
        *at = r = rec_new(x & 7);
    return r;
}
int rec_second(int x)
{
    struct rec *r = NULL;
    return ((int *)rec_ensure(&r, x))[1 + (x & 1)];
}
int *rec_tail(int x)
{
    struct rec *r = NULL;
    return (int *)rec_ensure(&r, x) + 2;
}
int main(int argc, char **argv)
{
    printf("%ld %ld %d %ld\n", put_point(argc), put_text(argv[0]), *node_body(argc), node_nth(argc));
    printf("%d %d %ld\n", rec_second(argc), *rec_tail(argc), made);
    return 0;
}
