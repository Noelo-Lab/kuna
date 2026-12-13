/* kuna `armtail` fixture: nested blocks that end in a guard and a return.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -o armtail_gcc_O2_x86_64 armtail.c  */
#include <stdio.h>

int dirty, verbose;
static int calls;

__attribute__((noipa)) void note(const char *s)
{
    calls++;
    fputs(s, stdout);
}

__attribute__((noipa)) int work(int k)
{
    calls++;
    return k * 3 + dirty;
}

/* The nested `if (m != 3) { ... } return -1;` gets an epilogue of its own,
   which structuring recovers as a guard. */
__attribute__((noipa)) int check(int n, int m)
{
    if (n < 0) {
        if (m != 3) {
            note("negative\n");
            work(m);
        }
        return -1;
    }
    if (work(n) > m)
        return -1;
    if (work(m) > n)
        return -1;
    return 0;
}

/* A void function keeps its guard. */
__attribute__((noipa)) void reset(int n)
{
    if (n > 2) {
        if (!verbose)
            return;
        note("reset\n");
        dirty--;
        return;
    }
    dirty = n;
    note("done\n");
    dirty++;
}

/* A returned variable keeps its guard. */
__attribute__((noipa)) int pick(int n, int m)
{
    int r = work(n);

    if (n > m) {
        if (r == 5)
            return r;
        note("pick\n");
        work(m);
        return r;
    }
    return work(r) + 1;
}

#ifndef ARMTAIL_NO_MAIN
int main(int argc, char **argv)
{
    (void)argv;
    dirty = argc > 1;
    verbose = argc > 2;
    reset(argc);
    return check(argc - 2, argc) + pick(argc, 1);
}
#endif
