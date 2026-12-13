/* kuna `errtail` fixture: guard clauses whose error tails gcc cross-jumps.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -o errtail_gcc_O2_x86_64 errtail.c  */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int calls;

__attribute__((noipa)) int step(char *p, int k)
{
    calls++;
    return p[0] != 'x' + k;
}

__attribute__((noipa)) char *make(const char *s)
{
    char *p = malloc(strlen(s) + 1);
    if (p)
        strcpy(p, s);
    return p;
}

/* Each failed step frees the buffer and returns 0; gcc shares those tails. */
__attribute__((noipa)) int commit(const char *a, const char *b, int extra)
{
    char *p;

    p = make(a);
    if (!step(p, 1)) {
        free(p);
        return 0;
    }
    if (!step(p, 2)) {
        free(p);
        return 0;
    }
    free(p);
    if (extra) {
        p = make(b);
        if (!step(p, 3)) {
            free(p);
            return 0;
        }
        if (!step(p, 4)) {
            free(p);
            return 0;
        }
        free(p);
    }
    p = make(b);
    if (!step(p, 5)) {
        free(p);
        return 0;
    }
    if (!step(p, 6)) {
        free(p);
        return 0;
    }
    free(p);
    return 1;
}

/* The source shares the tail itself: an if/else whose arms both test and
   then run the same code. It keeps its one tail. */
__attribute__((noipa)) void report(FILE *f, int mode, char *buf)
{
    if (mode) {
        if (step(buf, 7) < 0) {
            fputs("bad", stderr);
            return;
        }
    } else {
        if (step(buf, 8) < 0) {
            fputs("worse", stderr);
            return;
        }
    }
    fputs(buf, f);
}

/* One `||` guard: the two tests share the tail in the source too. */
__attribute__((noipa)) int both(const char *a)
{
    char *p = make(a);

    if (!step(p, 9) || !step(p, 10)) {
        free(p);
        return -1;
    }
    free(p);
    return 0;
}

#ifndef ERRTAIL_NO_MAIN
int main(int argc, char **argv)
{
    int r = commit(argc > 1 ? argv[1] : "y", argc > 2 ? argv[2] : "z", argc > 3);
    report(stdout, argc, "q\n");
    r += both(argc > 1 ? argv[1] : "w");
    printf("%d %d\n", r, calls);
    return 0;
}
#endif
