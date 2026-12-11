/* kuna `loopexitcond` fixture: loops whose exit tests open them. next()
   hands out the characters of `feed`, then -1, and poll1() fails `errs`
   times; each logs its call in `order`.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O0 -fno-inline -o loopexitcond_gcc_O0_x86_64 loopexitcond.c  */
#include <stdio.h>

int order[64];
int norder;
const char *feed;
int errs;
int seen;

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

int poll1(int k)
{
    if (norder < 64)
        order[norder++] = 200 + k;
    return errs-- > 0 ? -1 : 0;
}

/* A head call with two exit tests and a body. */
int gets_until(char *buf, int n, int k)
{
    int c;
    while ((c = next(k)) != -1 && !stop(c)) {
        if (n > 1) {
            *buf++ = c;
            n--;
        }
    }
    if (n > 0)
        *buf = 0;
    return c;
}

/* One exit test. */
int total(int k)
{
    int c, n = 0;
    while ((c = next(k)) > 0)
        n += c;
    return n * 3 + c;
}

/* A continue in the body re-runs the head. */
int skip(int k)
{
    int c, n = 0;
    while ((c = next(k)) != -1 && c != '.') {
        if (c == ' ')
            continue;
        n++;
    }
    return n * 256 + c;
}

/* An empty loop of two tests. */
int retry(int k, int e)
{
    while (poll1(k) < 0 && e == 4)
        ;
    return errs;
}

/* The head prints two statements: no fold. */
int two(int k)
{
    int c, n = 0;
    for (;;) {
        seen = n;
        c = next(k);
        if (c == -1)
            break;
        n += c;
    }
    return n;
}

/* The test compares the call's result with a variable: no fold. */
int upto(int k, int end)
{
    int c, n = 0;
    while ((c = next(k)) != end)
        n++;
    return n * 256 + c;
}

#ifndef LOOPEXITCOND_NO_MAIN
int main(void)
{
    char b[8];
    feed = "ab:c";
    printf("%d\n", gets_until(b, 8, 1));
    feed = "abc";
    printf("%d %d %d\n", total(2), skip(3), upto(4, 'c'));
    errs = 2;
    printf("%d %d\n", retry(5, 4), two(6));
    return 0;
}
#endif
