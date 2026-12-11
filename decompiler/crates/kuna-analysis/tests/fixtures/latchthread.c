/* kuna `dedupitetail thread` fixture: loops gcc -O2 compiles with two back
   edges because one path through the body skips a test it already knows the
   answer to.  scan() and refill() log each call in `order`; refill() succeeds
   `refills` times.  Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -fno-inline -fno-ipa-ra -o latchthread_gcc_O2_x86_64 latchthread.c  */
#include <stdio.h>

int order[64];
int norder;
int refills;
char *pos;
char *lim;
char *end;

static void note(int k)
{
    if (norder < 64)
        order[norder++] = k;
}

/* The first newline at or after p, or lim.  */
char *scan(char *p)
{
    note(1);
    while (p != lim && *p != '\n')
        p++;
    return p;
}

int refill(void)
{
    note(2);
    if (refills <= 0)
        return 0;
    refills--;
    lim = end;
    return 1;
}

/* The arm that refills the buffer leaves `lines` alone, so it jumps straight
   back to the body past the loop's test.  */
long skip_lines(long lines)
{
    while (lines) {
        pos = scan(pos);
        if (pos == lim) {
            if (!refill())
                break;
        } else {
            --lines;
            ++pos;
        }
    }
    return lines;
}

/* `*s == '&'` already says `*s != 0`, so the counting arm skips the test.  */
long count_amp(const char *s)
{
    long n = 0;
    do {
        if (*s == '&')
            n++;
    } while (*s++);
    return n;
}

#ifndef LATCHTHREAD_NO_MAIN
int main(void)
{
    char text[] = "a\nb\n\nc";
    pos = text;
    lim = text + 3;
    end = text + sizeof text - 1;
    refills = 1;
    long left = skip_lines(3);
    printf("%ld %ld %d\n", count_amp("a&b&&"), left, (int)(pos - text));
    return norder;
}
#endif
