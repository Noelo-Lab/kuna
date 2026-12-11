/* kuna `looptest` fixture: guarded loops with a C library locator call
   (__ctype_b_loc, __ctype_tolower_loc) hoisted between the guard and the loop.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -fno-inline -fno-tree-vectorize -o looptestlocator_gcc_O2_x86_64 looptestlocator.c  */
#include <ctype.h>
#include <stdio.h>

long count_alpha(const unsigned char *s, long n)
{
    long c = 0;
    for (long i = 0; i < n; i++)
        if (isalpha(s[i]))
            c++;
    return c;
}

void clear_upper(unsigned char *s)
{
    for (; *s; s++)
        if (isupper(*s))
            *s = '_';
}

void lower(char *s, long n)
{
    for (long i = 0; i < n; i++)
        s[i] = tolower((unsigned char)s[i]);
}

#ifndef LOOPTESTLOCATOR_NO_MAIN
int main(void)
{
    char b[] = "Ab C9z";
    clear_upper((unsigned char *)b);
    printf("%ld %s\n", count_alpha((const unsigned char *)"Ab C9", 5), b);
    lower(b, 3);
    printf("%s\n", b);
    return 0;
}
#endif
