/* kuna `boolbranch tree` fixture: optimized functions whose result is a
   short-circuit expression the compiler materializes with branches to shared
   or duplicated returns, and neighbours that keep their `if`.
     gcc -O2 -fno-inline -o boolrettree_gcc_O2_x86_64 boolrettree.c  */
#include <stdio.h>

struct rec {
    int a;
    int b;
    int c;
};

volatile int knob;

__attribute__((noipa)) int ready(int x)
{
    knob++;
    return x > 2;
}

__attribute__((noipa)) int valid(int x)
{
    knob += 2;
    return x != 7 ? x & 3 : 0;
}

int both(int x)
{
    return ready(x) && valid(x);
}

int match(const int *p, int v)
{
    return p != 0 && *p == v;
}

int any3(const struct rec *r)
{
    return r->a == 1 || r->b == 2 || valid(r->c);
}

int neither(int x)
{
    return !ready(x) && !valid(x + 1);
}

int pick(int x)
{
    if (ready(x))
        return valid(x);
    return 5;
}

int two_values(int x, int y)
{
    if (ready(x))
        return x == 4;
    return y == 2;
}

int all3(const int *a)
{
    return a[0] == 1 && a[1] == 2 && a[2] == 3;
}

int chain_calls(int x)
{
    return ready(x) && valid(x) && ready(x + 1);
}

int any_neg(const int *a)
{
    return a[0] < 0 || a[1] < 0 || ready(a[2]);
}

int same(int a, int b)
{
    if (a == b)
        return 1;
    return 0;
}

#ifndef BOOLRETTREE_NO_MAIN
int main(int argc, char **argv)
{
    struct rec r = { argc, argc, argc };
    int v = argc;
    (void)argv;
    printf("%d %d %d %d %d %d %d %d %d %d\n", both(argc), match(&v, argc), any3(&r), neither(argc), pick(argc),
           two_values(argc, argc), all3(&v), chain_calls(argc), any_neg(&v), same(argc, v));
    return 0;
}
#endif
