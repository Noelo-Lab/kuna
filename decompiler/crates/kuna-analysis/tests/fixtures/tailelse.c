/* kuna `tailelse` fixture: an if/else that ends a function, each arm of which
   gcc gives its own copy of the return.
   Built with gcc -O2 -fno-inline -o tailelse_gcc_O2_x86_64 tailelse.c  */
#include <stdio.h>

struct state { int wrap; int mode; };

int calls;

__attribute__((noinline)) int bad(struct state *s)
{
    calls++;
    return s == 0 || s->mode < 0;
}

/* Sets or clears bit 2 of wrap. */
__attribute__((noinline)) int validate(struct state *s, int check)
{
    if (bad(s))
        return -2;
    if (check && s->wrap)
        s->wrap |= 4;
    else
        s->wrap &= ~4;
    return 0;
}

#ifndef TAILELSE_NO_MAIN
int main(int argc, char **argv)
{
    struct state s = {argc, 1};
    printf("%d %d %d %d\n", validate(&s, argc > 1), s.wrap, s.mode, calls);
    return 0;
}
#endif
