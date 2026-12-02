/* kuna fixture: a loop whose null test jumps to the block that the switch's
   `continue` arms run, with no arm leaving the switch otherwise (each one
   continues, returns or does not return).  `fd` has sparse cases, which gcc
   lowers to a compare tree that kuna re-rolls into a switch; `fg` has dense
   ones, which gcc dispatches through a jump table.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O0 -o dropjump_gcc_O0_x86_64 dropjump.c
     gcc -O2 -fno-inline -fno-reorder-blocks-and-partition -o dropjump_gcc_O2_x86_64 dropjump.c */
#include <stddef.h>
#include <stdlib.h>

struct item { int type; int val; };

int fd(struct item **arr, int n)
{
    for (int i = 0; i < n; i++) {
        struct item *p = arr[i];
        if (p == NULL)
            continue;
        switch (p->type) {
        case 10: case 3000:
            continue;
        case 200: case 40000:
            return 1;
        default:
            abort();
        }
    }
    return 0;
}

int fg(struct item **arr, int n)
{
    for (int i = 0; i < n; i++) {
        struct item *p = arr[i];
        if (p == NULL)
            continue;
        switch (p->type) {
        case 0: case 2: case 5:
            continue;
        case 1: case 4:
            return 1;
        case 3: case 7:
            return 2;
        case 6:
            return 3;
        default:
            abort();
        }
    }
    return 0;
}

#ifndef DROPJUMP_NO_MAIN
int main(void) { return fd(0, 0) + fg(0, 0); }
#endif
