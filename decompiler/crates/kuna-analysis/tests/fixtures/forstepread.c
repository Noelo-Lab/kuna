/* kuna `forstep` fixture: counted loops whose body reads the stepped value
   or leaves the loop after the step. sink() logs its calls in `order`; each
   function returns a value the round trip compares.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -fno-inline -o forstepread_gcc_O2_x86_64 forstepread.c  */
#include <stdio.h>

long order[64];
int norder;

__attribute__((noipa)) void sink(long i, long v)
{
    if (norder < 64)
        order[norder++] = i * 1000 + v;
}

/* The body reads the stepped pointer. */
long scanpre(const char *p, const char *end)
{
    long n = 0;
    while (p != end) {
        p++;
        if (*p == 'a')
            n++;
        sink(n, 4);
    }
    return n;
}

/* The body reads the stepped counter in a call. */
int callnew(int n)
{
    int i = 0, c = 0;
    while (i < n) {
        i += 2;
        sink(i, 5);
        if (i & 4)
            c++;
    }
    return c;
}

/* An early return of the stepped pointer. */
const char *skipto(const char *p, const char *end, int c)
{
    while (p != end) {
        p++;
        if (*p == c)
            return p;
        sink(*p, 11);
    }
    return p;
}

/* An early return that does not read the counter. */
int findch(const char *s, int len, int ch)
{
    int i;
    for (i = 0; i < len; i++) {
        sink(i, 6);
        if (s[i] == ch)
            return 1;
        sink(i, 7);
    }
    return 0;
}

/* An early return that reads the stepped counter. */
int findidx(const int *a, int n, int x)
{
    int i = 0;
    while (i < n) {
        i++;
        if (a[i - 1] == x)
            return i;
        sink(i, 8);
    }
    return 0;
}

/* A break: the code after the loop reads the counter. */
int breakread(const int *a, int n)
{
    int i = 0;
    while (i < n) {
        i++;
        if (a[i - 1] < 0)
            break;
        sink(i, 9);
    }
    return i;
}

/* An inner loop reads the outer stepped value. */
int nestread(int n, int m)
{
    int i = 0, c = 0;
    while (i < n) {
        i++;
        for (int j = 0; j < m; j++)
            if ((i + j) & 1)
                c += i;
        sink(i, 10);
    }
    return c;
}

#ifndef FORSTEP_NO_MAIN
int main(void)
{
    int a[5] = {3, -1, 4, 0, 5};
    const char *s = "banana";
    printf("%ld %d %d %d %d %d %d\n", scanpre(s, s + 5), callnew(9), (int)(skipto(s, s + 5, 'n') - s),
           findch(s, 6, 'n'), findidx(a, 5, 4), breakread(a, 5), nestread(3, 4));
    return norder;
}
#endif
