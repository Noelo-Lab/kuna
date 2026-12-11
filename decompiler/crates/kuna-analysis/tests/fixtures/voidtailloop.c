/* kuna `voidtailreturn break` fixture: loops a void function ends with,
   left through the body.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -o voidtailloop_gcc_O2_x86_64 voidtailloop.c  */
#define _GNU_SOURCE
#include <stdio.h>
#include <string.h>

struct filter {
    char *pos;
    char *lim;
    int refills;
};

static int calls;

__attribute__((noipa)) int step(int v)
{
    calls++;
    return v < 0;
}

__attribute__((noipa)) int refill(struct filter *f)
{
    calls++;
    return f->refills-- > 0;
}

/* The exit test sits in the middle of the body: prints `break;`. */
__attribute__((noipa)) void skip(struct filter *f, long lines)
{
    while (lines) {
        f->pos = rawmemchr(f->pos, '\n');
        if (f->pos == f->lim) {
            if (!refill(f))
                break;
        } else {
            --lines;
            ++f->pos;
        }
    }
}

/* A counted loop left early: prints `break;`. */
__attribute__((noipa)) void sum_until(const int *a, int n, long *out)
{
    for (int i = 0; i < n; i++) {
        if (step(a[i]))
            break;
        *out += a[i];
    }
}

/* Code follows the loop: the exit is the source's `return`. */
__attribute__((noipa)) void sum_then_mark(const int *a, int n, long *out)
{
    for (int i = 0; i < n; i++) {
        if (step(a[i]))
            return;
        *out += a[i];
    }
    *out = -*out;
}

#ifndef VOIDTAILLOOP_NO_MAIN
int main(int argc, char **argv)
{
    char text[] = "a\nb\nc\nd\n";
    struct filter f = { text, text + sizeof text - 2, argc };
    int a[] = { 1, 2, argc - 2, 4 };
    long s1 = 0, s2 = 0;
    skip(&f, argc + 1);
    sum_until(a, 4, &s1);
    sum_then_mark(a, 4, &s2);
    printf("%ld %d %ld %ld\n", (long)(f.pos - text), calls, s1, s2);
    return 0;
}
#endif
