/* kuna `condfold auto` in unoptimized functions: a chain of tests into an
   ordinary block folds into one condition when that removes a goto the source
   does not have, and never when it removes the author's own `goto`.  Built by
   gcc 11.4 with `-O0`. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

struct meter {
    int in, out;
};

struct entry {
    char *user, *file, *tab;
    struct entry *next;
};

int col;
struct entry *entries;

__attribute__((noinline)) int get_in(struct meter *m)
{
    return m->in;
}

__attribute__((noinline)) int get_out(struct meter *m)
{
    return m->out;
}

__attribute__((noinline)) void put(const char *f, int a)
{
    col += printf(f, a);
}

__attribute__((noinline)) void put2(const char *f, int a, int b)
{
    col += printf(f, a, b);
}

__attribute__((noinline)) void show(struct meter *m, int fancy)
{
    if (get_in(m) == 0 || get_in(m) == get_out(m))
        put(fancy ? "speed %d;" : "%d\n", get_out(m));
    else
        put2(fancy ? "in %d out %d;" : "%d %d\n", get_in(m), get_out(m));
    if (!fancy)
        col = 0;
}

__attribute__((noinline)) void drop(struct entry *e)
{
    free(e->user);
    free(e->file);
    free(e->tab);
    free(e);
}

__attribute__((noinline)) void add(const char *user, const char *file, const char *tab)
{
    struct entry *e;

    e = calloc(1, sizeof(*e));
    if (e == NULL)
        return;

    if (user)
        if ((e->user = strdup(user)) == NULL)
            goto cleanup;

    if (file)
        if ((e->file = strdup(file)) == NULL)
            goto cleanup;

    if (tab)
        if ((e->tab = strdup(tab)) == NULL)
            goto cleanup;

    e->next = entries;
    entries = e;
    return;

cleanup:
    drop(e);
}

#ifndef O0FOLD_NO_MAIN
int main(int argc, char **argv)
{
    struct meter m = { argc, 2 };
    show(&m, argc > 2);
    add(argv[0], argc > 1 ? argv[1] : NULL, NULL);
    printf("%d %p\n", col, (void *)entries);
    return 0;
}
#endif
