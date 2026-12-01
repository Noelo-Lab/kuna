/* kuna `chainassoc` fixture: short-circuit chains whose operands log the
   order they run in. `range` is compiled optimized so its chain is an
   expression rather than branches, and `sep` so that a chain of `||` heads
   the second clause of another chain.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O0 -fno-inline -o chainassoc_gcc_O0_x86_64 chainassoc.c  */
#include <stdio.h>

int order[8];
int norder;
int knob;

int t(int i, int v)
{
    order[norder++] = i;
    return v;
}

int kex(int a, int b, int c, int d, int e)
{
    return t(0, a) >= 1 && t(1, b) <= 49 && t(2, c) != 5 && t(3, d) != 6 && t(4, e) != 7;
}

int odd(int a, int b, int c, int d, int e)
{
    if (t(0, a) < 1 || t(1, b) > 49 || t(2, c) == 5 || t(3, d) == 6 || t(4, e) == 7)
        return 1;
    return 0;
}

int keep(int a, int b, int c)
{
    if (t(0, a) == 3 || (t(1, b) != 5 && t(2, c) != 6))
        return 1;
    return 0;
}

int comma(int a, int b, int c, int d, int e)
{
    int x;
    return t(0, a) >= 1 && t(1, b) <= 49 && t(2, c) != 5 && (x = t(3, d)) != 6 && x + e != 7;
}

int scan(const char *s, int f)
{
    int i, n = 0;
    for (i = 0; s[i] != 0; i++)
        if (s[i] != '.' && s[i] != ':' && s[i] != '/' && s[i] != '-' && s[i] != '_' && (f & 1))
            n++;
    return n;
}

__attribute__((optimize("O2"))) int range(int a)
{
    int v = t(0, a);
    return v >= 1 && v <= 49 && v != 5 && v != 6 && v != 7;
}

__attribute__((optimize("O2"))) int sep(const char *s, int k)
{
    const char *p;
    for (p = s; *p; p++)
        if (*p == '\t' || *p == '\n' || *p == '\r' || ((*p == ':' || *p == ' ') && k != 3))
            return -1;
    return 0;
}

#ifndef CHAINASSOC_NO_MAIN
int main(int argc, char **argv)
{
    (void)argv;
    return kex(argc, 2, 3, 4, 5) + odd(argc, 5, 6, 7, 8) + keep(argc, 1, 2) + comma(argc, 2, 3, 4, 5) + scan("a.b", argc)
        + range(argc) + sep("a b", argc);
}
#endif
