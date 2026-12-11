/* kuna `stdiomacro` fixture: glibc's inline putc_unlocked / getc_unlocked
   family, which gcc -O2 expands into a buffer-pointer test, a fast store or
   load and a call to __overflow / __uflow. Each function is noipa so it stays
   whole while the glibc inlines expand inside it.
   Built with Ubuntu 22.04's gcc 11.4 and glibc 2.35:
     gcc -O2 -o stdiomacro_gcc_O2_x86_64 stdiomacro.c  */
#define _GNU_SOURCE
#include <stdio.h>

int printed;
int column;
long lines;

/* A separator before every element but the first. */
__attribute__((noipa)) void sep_puts(const char *s)
{
    if (printed)
        putchar_unlocked(' ');
    printed = 1;
    fputs_unlocked(s, stdout);
}

/* A newline to a stream argument, as the function's last act. */
__attribute__((noipa)) void put_nl(FILE *fp)
{
    putc_unlocked('\n', fp);
}

/* The result is tested. */
__attribute__((noipa)) int put_checked(int c, FILE *fp)
{
    if (putc_unlocked(c, fp) == EOF)
        return -1;
    return 1;
}

/* A run of spaces. */
__attribute__((noipa)) void put_spaces(int n, FILE *fp)
{
    while (n-- > 0)
        fputc_unlocked(' ', fp);
}

/* Every byte of a string. */
__attribute__((noipa)) void put_str(const unsigned char *s, FILE *fp)
{
    for (; *s; s++)
        putc_unlocked(*s, fp);
}

/* Lines read to the end of the stream. */
__attribute__((noipa)) long count_lines(FILE *fp)
{
    long n = 0;
    int c;
    while ((c = getc_unlocked(fp)) != EOF)
        if (c == '\n')
            n++;
    return n;
}

/* The first byte of stdin that is not a blank. */
__attribute__((noipa)) int first_nonblank(void)
{
    int c;
    do
        c = getchar_unlocked();
    while (c == ' ');
    return c;
}

/* A byte read and echoed, its value returned. */
__attribute__((noipa)) int echo_byte(FILE *in, FILE *out)
{
    int c = fgetc_unlocked(in);
    if (c != EOF) {
        putc_unlocked(c, out);
        lines += c == '\n';
    }
    return c;
}

/* Spaces up to a column the global keeps (gcc keeps it in a register on the
   fast path and reloads it after the call). */
__attribute__((noipa)) void indent_to(int to)
{
    while (column < to) {
        putchar_unlocked(' ');
        column++;
    }
}

#ifndef STDIOMACRO_NO_MAIN
int main(void)
{
    sep_puts("a");
    sep_puts("b");
    put_nl(stdout);
    put_checked('x', stdout);
    put_spaces(3, stdout);
    put_str((const unsigned char *)"str\n", stdout);
    indent_to(4);
    return (int)count_lines(stdin) + first_nonblank() + echo_byte(stdin, stdout);
}
#endif
