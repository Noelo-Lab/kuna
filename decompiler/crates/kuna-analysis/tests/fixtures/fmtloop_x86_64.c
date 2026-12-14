/* A format pointer the compiler keeps in a callee-saved register across a loop
 * (formatstring static): the call's own block copies it from r12, set before the
 * loop, and the printed value also feeds the loop test. */
#include <stdio.h>

char *names[] = {"alpha", "beta", "gamma", 0};

__attribute__((noinline)) void list_names(FILE *fp)
{
    for (int i = 0; names[i]; i++)
        fprintf(fp, "%s\n", names[i]);
}

__attribute__((noinline)) void list_flush(FILE *fp, char **v)
{
    for (int i = 0; v[i]; i++) {
        fprintf(fp, "<%s>\n", v[i]);
        fflush(fp);
    }
}

int main(int argc, char **argv)
{
    list_names(stdout);
    list_flush(stdout, argv);
    return 0;
}
