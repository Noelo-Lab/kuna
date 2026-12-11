/* kuna `loopcontinue auto` fixture: `while` loops whose `continue;`
   statements go to the loop test gcc -O0 lays out after the body. next()
   hands out the characters of `feed`, then -1; each helper logs its call in
   `order`.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O0 -fno-inline -o loopcontinuehead_gcc_O0_x86_64 loopcontinuehead.c  */
#include <stdio.h>

int order[64];
int norder;
const char *feed;

int next(int k)
{
    if (norder < 64)
        order[norder++] = k;
    if (!*feed)
        return -1;
    return *feed++;
}

int stop(int c)
{
    if (norder < 64)
        order[norder++] = 100 + c;
    return c == ':' || c == ';';
}

/* An `||` group and a call test, each its own `continue;`. */
int words(int k)
{
    int c, n = 0;
    while ((c = next(k)) != -1) {
        n++;
        if (c == ' ' || c == '\t')
            continue;
        if (stop(c))
            continue;
        n += 10;
    }
    return n * 256 + c;
}

/* A `break;` before two `continue;` statements. */
int fields(int k)
{
    int c, n = 0;
    while ((c = next(k)) != -1) {
        if (c == '.')
            break;
        if (c == ' ')
            continue;
        if (stop(c))
            continue;
        n++;
    }
    return n * 256 + c;
}

#ifndef LOOPCONTINUEHEAD_NO_MAIN
int main(void)
{
    feed = "a b:\tc;d";
    printf("%d\n", words(1));
    feed = "a b:c.d";
    printf("%d\n", fields(2));
    return 0;
}
#endif
