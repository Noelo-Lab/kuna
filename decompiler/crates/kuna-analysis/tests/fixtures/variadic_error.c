/* A variadic function that does not return hands its va_list on in the last argument
   register, and its callers pass only the arguments they have.  */
#include <stdarg.h>

#define API __declspec(dllexport)
#define NOINLINE __attribute__((noinline, noclone))

struct state { int top; int bottom; void *jump; };

API NOINLINE int format(char *out, unsigned size, const char *text, va_list values)
{
    unsigned n = 0;
    for (; *text && n + 1 < size; text++) {
        int c = *text;
        if (c == '%')
            c = va_arg(values, int);
        out[n++] = (char)c;
    }
    out[n] = 0;
    return (int)n;
}

API NOINLINE __attribute__((noreturn)) void leave(struct state *s, const char *text)
{
    ((void (*)(const char *))s->jump)(text);
    __builtin_trap();
}

API NOINLINE __attribute__((noreturn)) void fail(struct state *s, const char *text, ...)
{
    char out[256];
    va_list values;
    va_start(values, text);
    format(out, sizeof out, text, values);
    va_end(values);
    leave(s, out);
}

API NOINLINE void pop(struct state *s, int count)
{
    s->top -= count;
    if (s->top < s->bottom) {
        s->top = s->bottom;
        fail(s, "underflow");
    }
}

API int drop(struct state *s)
{
    pop(s, 1);
    return s->top;
}
