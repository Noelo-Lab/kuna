/* looplead: loops a void function ends with whose exit test opens the body. */
#include <stdio.h>

volatile int pending;
volatile int stops;
int handled;
int raised;
int calls;

__attribute__((noinline)) void handle(int sig) { handled += sig; calls++; }
__attribute__((noinline)) void lift(int sig) { raised += sig; if (stops > 0) stops--; else pending = 0; }
__attribute__((noinline)) void mask(int how, int *set) { set[0] = how; }

/* The source's two-term condition: the loop test is a compound condition. */
__attribute__((noinline)) void drain(void)
{
    while (pending || stops) {
        int saved[4];
        mask(0, saved);
        int sig = pending;
        if (stops)
            stops--;
        handle(sig);
        mask(2, saved);
        if (!sig)
            continue;
        lift(sig);
    }
}

/* The same loop followed by a store: its exit is not the function end. */
__attribute__((noinline)) void drain_count(void)
{
    while (pending || stops) {
        int saved[4];
        mask(0, saved);
        int sig = pending;
        if (stops)
            stops--;
        handle(sig);
        mask(2, saved);
        if (!sig)
            continue;
        lift(sig);
    }
    handled = -handled;
}

#ifndef LOOPLEAD_NO_MAIN
int main(void)
{
    int o = 0;
    pending = 2; stops = 3;
    drain();
    pending = 1; stops = 1;
    drain_count();
    printf("%d %d %d\n", handled, raised, o);
    return 0;
}
#endif
