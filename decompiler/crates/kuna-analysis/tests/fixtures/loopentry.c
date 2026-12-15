/* kuna `testjoin entry` fixture: loops gcc -O2 enters at their test from two
   places.  Each loop is rotated: a copy of its test runs in front of it and the
   test proper sits at the bottom of the body.  A path that skips earlier work
   jumps straight to that bottom test, so the loop has a second entry.  Built
   with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -fno-inline -fno-ipa-ra -o loopentry_gcc_O2_x86_64 loopentry.c  */
#include <stdio.h>
#include <stdlib.h>

struct node {
    struct node *next;
    int id;
};

struct lists {
    char name[4096];
    struct node *a, *b, *c;
};

/* Copy dirname and a '/' unless dirname is ".", then name (coreutils ls).  */
void attach(char *dest, const char *dirname, const char *name)
{
    const char *dirnamep = dirname;
    if (dirname[0] != '.' || dirname[1] != 0) {
        while (*dirnamep)
            *dest++ = *dirnamep++;
        if (dirnamep > dirname && dirnamep[-1] != '/')
            *dest++ = '/';
    }
    while (*name)
        *dest++ = *name++;
    *dest = 0;
}

/* Free three lists in turn (kmod depmod cfg_free).  */
void free_lists(struct lists *l)
{
    while (l->a) {
        struct node *t = l->a;
        l->a = t->next;
        free(t);
    }
    while (l->b) {
        struct node *t = l->b;
        l->b = t->next;
        free(t);
    }
    while (l->c) {
        struct node *t = l->c;
        l->c = t->next;
        free(t);
    }
}

#ifndef LOOPENTRY_NO_MAIN
int main(int argc, char **argv)
{
    char buf[256];
    static struct lists l;
    for (int i = 0; i < argc; i++) {
        struct node *n = malloc(sizeof *n);
        n->next = l.a;
        n->id = i;
        l.a = n;
    }
    attach(buf, argc > 1 ? argv[1] : ".", argc > 2 ? argv[2] : "x");
    free_lists(&l);
    printf("%s\n", buf);
    return 0;
}
#endif
