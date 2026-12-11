#include <err.h>

void report(int, int);

void quit(int code, const char *format)
{
    errx(code, format);
}

void fail(int code, const char *name)
{
    err(code, "%s", name);
}

void note(int a, int b)
{
    report(a, b);
}
