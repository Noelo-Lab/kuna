/* kuna PR 1928 review: the variadic-slot rules of kuna_varargstale are for
   x86-32, where callee pops decide whether a GCC frame's outgoing slots line
   up. On x86-64 every pop is known, and a long double sprintf takes on the
   stack arrives as an 8-byte and a 2-byte piece in the slot adjust_value's
   argument used; joining pieces there (a rule meant for a %Lf after an
   x86-32 double call) gave coreutils human_readable an invented argument.
   human mirrors it.

   Build (Ubuntu GCC 11.4.0, glibc): gcc -O0 -g -o varargstale_ld_x86_64
          varargstale_ld_x86_64.c */
#include <stdio.h>
#include <string.h>
char buf[652];
static long double adjust_value(int inexact_style, long double value)
{
    if (inexact_style != 2 && value < 18446744073709551615.0L) {
        unsigned long u = value;
        value = u + (inexact_style == 1 && u != value);
    }
    return value;
}
int human(unsigned long n, int base, int style, int show)
{
    long double damt = n;
    long double e = 1;
    int exponent = 0;
    do {
        e *= base;
        exponent++;
    } while (e * base <= damt && exponent < 8);
    damt /= e;
    if (show) {
        sprintf(buf, "%.1Lf", adjust_value(style, damt));
        if (strlen(buf) > 4)
            sprintf(buf, "%.0Lf", adjust_value(style, damt * 10) / 10);
    } else
        sprintf(buf, "%.0Lf", adjust_value(style, damt));
    return exponent;
}
int main(int argc, char **argv) { return human(argc * 1000ul, 1024, argc & 3, argc > 1); }
