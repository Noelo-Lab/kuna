/* kuna `loopexitcond tail`/`calltail` fixture: do loops whose body ends in exit tests.
   next() hands out the characters of `feed`, then -1; each call is logged in
   `order`.
   Built with gcc -O0 -fno-inline -o loopexittail_gcc_O0_x86_64 loopexittail.c  */
#include <stdio.h>

int order[64];
int norder;
const char *feed;
int seen;

int next(int k)
{
    if (norder < 64)
        order[norder++] = k;
    if (!*feed)
        return -1;
    return *feed++;
}

/* A head call and two exit tests: the loop is only its condition. */
int flush(int k)
{
    int c;
    while ((c = next(k)) != '\n' && c != -1)
        continue;
    return c;
}

/* A statement before the tests. */
long trim(char *s, char *x)
{
    do {
        x--;
    } while (x >= s && *x == ' ');
    return x - s;
}

/* Three tests after the head call. */
int three(int k)
{
    int c;
    do {
        c = next(k);
    } while (c != 'x' && c != 'y' && c > 0);
    return c;
}

/* A counter test written as a break before the bottom test. */
int capped(int k)
{
    int n = 0;
    do {
        n++;
        if (n > 3)
            break;
    } while (next(k) > 0);
    return n;
}

/* A continue reaches the bottom test alone: no fold. */
int spaces(int k)
{
    int c, n = 0;
    do {
        c = next(k);
        if (c == ' ')
            continue;
        n++;
        if (c == '.')
            break;
    } while (c != -1);
    return n * 256 + c;
}

/* A statement between two exit tests: only the later test folds. */
int between(int k)
{
    int c;
    do {
        c = next(k);
        if (c == 'a')
            break;
        seen = c;
        if (c == 'b')
            break;
    } while (c != -1);
    return c;
}

/* Compiled with optimization, no call just before the exit test: tail and
   calltail leave it as structured, alltail folds it. */
__attribute__((optimize("O2"))) int polled(int k)
{
    int n = 0;
    do {
        n += next(k);
        if (n > 300)
            break;
    } while (next(k + 1) > 0);
    seen = n;
    next(k + 2);
    return n;
}

/* Compiled with optimization, a call just before the exit test: calltail
   folds it as well. */
__attribute__((optimize("O2"))) int drained(int k)
{
    int c, n = 0;
    do {
        n++;
        c = next(k);
        if (c == k + 'a')
            break;
    } while (c > 0);
    seen = n;
    next(k + 2);
    return c;
}

#ifndef LOOPEXITTAIL_NO_MAIN
int main(void)
{
    char s[] = "ab  ";
    feed = "ab\nc";
    printf("%d %ld\n", flush(1), trim(s, s + 4));
    feed = "abxc";
    printf("%d %d\n", three(2), capped(3));
    feed = "a b.c";
    printf("%d %d\n", spaces(4), between(5));
    feed = "abcdef";
    printf("%d\n", polled(6));
    feed = "abhcd";
    printf("%d\n", drained(7));
    return 0;
}
#endif
