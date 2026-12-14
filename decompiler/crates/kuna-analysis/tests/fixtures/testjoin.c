/* kuna `testjoin` fixture: tests gcc -O2 copies into two paths (a rotated
   `a || b` loop test, a loop entered past its first test). Each function
   returns a value the round trip compares.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -fno-inline -o testjoin_gcc_O2_x86_64 testjoin.c  */
#include <stdio.h>

/* The `' '` test is copied in front of the loop and to the bottom of its body. */
const char *skip_space(const char *s)
{
    while (*s == ' ' || *s == '\t')
        s++;
    return s;
}

/* A range test: the two copies branch with opposite senses and stay apart. */
int count_blanks(const char *s, int *len)
{
    int n = 0;
    while (*s == ' ' || *s == '\n' || *s == '\t') {
        s++;
        n++;
    }
    *len = n;
    return *s;
}

/* A counter carried around both copies of the test. */
int lead_ws(const char *s)
{
    int n = 0;
    while (*s == ' ' || *s == '\t') {
        s++;
        n++;
    }
    return n;
}

/* Words separated by blanks. */
int count_words(const char *s)
{
    int n = 0;
    for (;;) {
        while (*s == ' ' || *s == '\t')
            s++;
        if (!*s)
            break;
        n++;
        while (*s && *s != ' ' && *s != '\t')
            s++;
    }
    return n;
}

#ifndef TESTJOIN_NO_MAIN
int main(int argc, char **argv)
{
    const char *s = argc > 1 ? argv[1] : " \t x y";
    int n = 0;
    printf("%s %d %d %d %d\n", skip_space(s), count_blanks(s, &n), n, lead_ws(s), count_words(s));
    return 0;
}
#endif
