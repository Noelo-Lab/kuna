/* kuna `tailjoin` fixture.
 * Built with gcc -O2 -o tailjoin_gcc_O2_x86_64 tailjoin.c
 * gcc gives the call path through reset() its own copy of the final store
 * and epilogue. */
#ifndef TAILJOIN_NO_MAIN
#include <stdio.h>
#endif

void *table;
int disposed;

__attribute__((noipa)) void dispose(void *p)
{
    disposed += p != 0;
}

__attribute__((noinline)) void reset(void)
{
    if (table)
        dispose(table);
    table = 0;
}

#ifndef TAILJOIN_NO_MAIN
int main(int argc, char **argv)
{
    (void)argv;
    table = argc > 1 ? (void *)&disposed : 0;
    reset();
    table = &disposed;
    reset();
    printf("%d %p\n", disposed, table);
    return 0;
}
#endif
