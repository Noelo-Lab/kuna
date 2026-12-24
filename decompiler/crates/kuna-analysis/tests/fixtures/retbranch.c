/* kuna `retbranch` fixture.
 * Built with gcc -O0 -o retbranch_gcc_O0_x86_64 retbranch.c
 * At -O0 gcc keeps a branch for each source if, also one whose two arms
 * return the same constant. */
#ifndef RETBRANCH_NO_MAIN
#include <stdio.h>
#endif

int probes;

__attribute__((noipa)) int probe(int x)
{
    probes++;
    return x & 1;
}

int check(int x)
{
    if (probe(x))
        return 7;
    return 7;
}

#ifndef RETBRANCH_NO_MAIN
int main(int argc, char **argv)
{
    (void)argv;
    printf("%d %d\n", check(argc), probes);
    return 0;
}
#endif
