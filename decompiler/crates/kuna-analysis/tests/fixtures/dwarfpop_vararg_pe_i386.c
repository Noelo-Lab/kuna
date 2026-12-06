/* kuna PR 1928 review: calls whose arguments line up only once every pop
   in the function is right. setfuncs passes checkversion a double across
   two outgoing slots and then error's variadic argument in the upper one;
   errorfb and lexerror (-O0) leave an earlier call's argument in a slot a
   later variadic call does not use; conv (assembly, no debug information)
   frees ctor's argument with `pop edx` and returns its own in EAX.

   Build (MinGW-w64 GCC 15.2.0): i686-w64-mingw32-gcc -O2 -g -fno-inline
          -nostdlib -Wl,-e,__start -o dwarfpop_vararg_pe_i386.exe
          dwarfpop_vararg_pe_i386.c */
typedef __builtin_va_list va_list;
#define va_start(v, l) __builtin_va_start(v, l)
#define va_end(v) __builtin_va_end(v)
#define va_arg(v, t) __builtin_va_arg(v, t)

struct state { int top; char buf[256]; const char *source; int linenumber; };
struct debug { const char *name, *namewhat, *what; int currentline, linedefined; char short_src[60]; };
struct reg { const char *name; int (*func)(struct state *); };

volatile int sink;

__attribute__((noinline, noclone)) const char *pushvfstring(struct state *L, const char *fmt, va_list ap)
{
    int n = 0;
    for (; *fmt; fmt++)
        if (*fmt == '%')
            n += va_arg(ap, int);
    L->top += n;
    return L->buf;
}

__attribute__((noinline, noclone)) const char *pushfstring(struct state *L, const char *fmt, ...)
{
    va_list ap;
    const char *s;
    va_start(ap, fmt);
    s = pushvfstring(L, fmt, ap);
    va_end(ap);
    return s;
}

__attribute__((noinline, noclone)) int error(struct state *L, const char *fmt, ...)
{
    va_list ap;
    va_start(ap, fmt);
    pushvfstring(L, fmt, ap);
    va_end(ap);
    return L->top;
}

__attribute__((noinline, noclone)) void checkversion(struct state *L, double ver)
{
    if (ver != 502.0)
        sink = (int)ver + L->top;
}

__attribute__((noinline, noclone)) int checkstack(struct state *L, int n)
{
    return L->top + n < 200;
}

__attribute__((noinline, noclone)) void pushclosure(struct state *L, int (*f)(struct state *), int n)
{
    L->top += n + (f != 0);
}

void setfuncs(struct state *L, const struct reg *l, int nup)
{
    checkversion(L, 502.0);
    if (!checkstack(L, nup + 20))
        error(L, "stack overflow (%s)", "too many upvalues");
    for (; l->name; l++)
        pushclosure(L, l->func, nup);
}

__attribute__((optimize("O0"))) void errorfb(struct state *L, struct debug *ar)
{
    pushfstring(L, "%s:", ar->short_src);
    if (ar->currentline > 0)
        pushfstring(L, "%d:", ar->currentline);
    if (*ar->namewhat != '\0')
        pushfstring(L, " in function '%s'", ar->name);
    else if (*ar->what == 'm')
        pushfstring(L, " in main chunk");
    else
        pushfstring(L, " in function <%s:%d>", ar->short_src, ar->linedefined);
}

__attribute__((noinline, noclone)) void chunkid(char *out, const char *source, int len)
{
    while (--len > 0 && *source)
        *out++ = *source++;
    *out = 0;
}

__attribute__((noinline, noclone)) const char *txttoken(struct state *L, int token)
{
    return token > 256 ? L->buf : L->source;
}

__attribute__((optimize("O0"))) void lexerror(struct state *ls, const char *msg, int token)
{
    char buff[80];
    chunkid(buff, ls->source, 80);
    msg = pushfstring(ls, "%s:%d: %s", buff, ls->linenumber, msg);
    if (token)
        pushfstring(ls, "%s near %s", msg, txttoken(ls, token));
    sink = ls->top;
}

struct str { char *p; int n; };

__attribute__((noinline, noclone)) void ctor(struct str *s)
{
    s->p = 0;
    s->n = 0;
}

/* conv(struct str *ret): constructs *ret, returns ret, pops it (`ret 4`). */
__asm__(".text\n"
        ".globl _conv\n"
        "_conv:\n"
        "  push %ebp\n"
        "  mov %esp,%ebp\n"
        "  push %ebx\n"
        "  sub $4,%esp\n"
        "  mov 8(%ebp),%ebx\n"
        "  mov %ebx,(%esp)\n"
        "  call _ctor\n"
        "  pop %edx\n"
        "  mov %ebx,%eax\n"
        "  pop %ebx\n"
        "  pop %ebp\n"
        "  ret $4\n");
struct str *conv(struct str *ret);

static const struct reg regs[] = { { "f", 0 }, { 0, 0 } };

void _start(void)
{
    struct state L = { 0 };
    struct debug ar = { "f", "", "m", 3, 1, "src" };
    struct str s;
    setfuncs(&L, regs, 2);
    errorfb(&L, &ar);
    lexerror(&L, "bad", 300);
    sink = conv(&s)->n;
}
