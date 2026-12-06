/* kuna PR 1928 review: the variadic-slot rules of kuna_varargstale are for
   x86-32, where callee pops decide whether a GCC frame's outgoing slots line
   up. On x86-64 every pop is known, and a long double sprintf takes on the
   stack arrives as an 8-byte and a 2-byte piece; joining those (a rule meant
   for a %Lf after an x86-32 double call) changed coreutils human_readable.
   human mirrors it: x86-64 output stays as on main.

   Build (Ubuntu GCC 11.4.0, glibc): gcc -O0 -g -o varargstale_ld_x86_64
          varargstale_ld_x86_64.c */
#include <stdio.h>
#include <string.h>
char buf[652];
long double value;
int human(unsigned long n, int base, int show)
{
    long double damt = n;
    long double e = 1;
    int exponent = 0;
    do {
        e *= base;
        exponent++;
    } while (e * base <= damt && exponent < 8);
    damt /= e;
    memcpy(&value, &damt, 10);
    if (show)
        sprintf(buf, "%.1Lf", damt);
    else
        sprintf(buf, "%.0Lf", damt * 10 / 10);
    return exponent;
}
int main(int argc, char **argv) { return human(argc * 1000ul, 1024, argc > 1); }
