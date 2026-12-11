/* kuna PR 1928 review: calls whose arguments line up only once every pop
   in the function is right. setfuncs passes checkversion a double across
   two outgoing slots and then error's variadic argument in the upper one;
   errorfb and lexerror (-O0) leave an earlier call's argument in a slot a
   later variadic call does not use; conv (assembly, no debug information)
   frees ctor's argument with `pop edx` and returns its own in EAX; tempo
   passes trace two pointers in the slots its second call writes a double
   across; next1 and pcallk (assembly) pop into EDX the slot that held their
   last call's argument; wide passes trace a double and a long long from a
   struct in the slots an earlier call's double covered; setloc (-O0) calls
   the setlocale import through EAX after two calls whose pops their returns
   prove; wide_ld passes trace a long double there; strlist passes vjoin,
   which walks a NULL-terminated list of strings, a first string that reads
   like a format.

   Build (MinGW-w64 GCC 15.2.0): i686-w64-mingw32-gcc -O2 -g -fno-inline
          -nostdlib -Wl,-e,__start -o dwarfpop_vararg_pe_i386.exe
          dwarfpop_vararg_pe_i386.c -lmsvcrt */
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

__attribute__((noinline, noclone)) int fill(struct state *z)
{
    return z->top++;
}

__attribute__((noinline, noclone)) int gettop(struct state *L)
{
    return L->top;
}

/* next1(ls, c), regparm(2) like lua's check_next1: frees fill's argument with
   the `pop edx` that also frees its frame. */
__asm__(".text\n"
        ".globl _next1\n"
        "_next1:\n"
        "  cmp %edx,(%eax)\n"
        "  jne 1f\n"
        "  push %ebp\n"
        "  mov %esp,%ebp\n"
        "  push %ebx\n"
        "  mov %eax,%ebx\n"
        "  push %ecx\n"
        "  mov 0x108(%eax),%eax\n"
        "  mov %eax,(%esp)\n"
        "  call _fill\n"
        "  mov %eax,(%ebx)\n"
        "  mov $1,%eax\n"
        "  pop %edx\n"
        "  pop %ebx\n"
        "  pop %ebp\n"
        "  ret\n"
        "1:\n"
        "  xor %eax,%eax\n"
        "  ret\n");
int __attribute__((regparm(2))) next1(struct state *ls, int c);

/* pcallk(L, status, extra), like lua's finishpcall: `pop edx; pop ecx`
   free the frame after the last call's argument was written there. */
__asm__(".text\n"
        ".globl _pcallk\n"
        "_pcallk:\n"
        "  push %ebp\n"
        "  mov %esp,%ebp\n"
        "  push %ebx\n"
        "  sub $8,%esp\n"
        "  mov 8(%ebp),%ebx\n"
        "  mov %ebx,(%esp)\n"
        "  call _gettop\n"
        "  sub 0x10(%ebp),%eax\n"
        "  pop %edx\n"
        "  pop %ecx\n"
        "  pop %ebx\n"
        "  pop %ebp\n"
        "  ret\n");
int pcallk(struct state *L, int status, int extra);

__attribute__((noinline, noclone)) void trace(struct state *L, const char *fmt, ...)
{
    va_list ap;
    va_start(ap, fmt);
    pushvfstring(L, fmt, ap);
    va_end(ap);
}

void tempo(struct state *L, void *iface, void *stream, const double *t)
{
    trace(L, "%p, %p\n", iface, stream);
    trace(L, " - dblTempo = %g\n", *t);
    sink = L->top;
}

struct rec { int k; double d; long long q; };

__attribute__((noinline, noclone)) void takes_d(int k, double d)
{
    sink = k + (int)d;
}

void wide(struct state *L, struct rec *s, int k)
{
    takes_d(k, s->d);
    trace(L, "%f %d\n", s[k].d, k);
    takes_d(k, s->d);
    trace(L, "%lld|%d\n", s[k].q, k);
    takes_d(k, s->d);
    trace(L, "%I64d|%d\n", s->q, k);
}

__declspec(dllimport) char *__cdecl setlocale(int category, const char *locale);

__attribute__((noinline, noclone)) const char *optstring(struct state *L, int narg, const char *def, unsigned *l)
{
    return narg > L->top ? def : L->buf + (l ? *l : 0);
}

__attribute__((noinline, noclone)) int checkoption(struct state *L, int narg, const char *def, const char *const lst[])
{
    return narg + (def != 0) + (lst[0] != 0) + L->top;
}

__attribute__((noinline, noclone)) void pushstring(struct state *L, const char *s)
{
    L->top += s != 0;
}

static const int cats[] = { 0, 1, 2 };
static const char *const catnames[] = { "all", "collate", 0 };

__attribute__((optimize("O0"))) int setloc(struct state *L)
{
    const char *l = optstring(L, 1, 0, 0);
    int op = checkoption(L, 2, "all", catnames);
    pushstring(L, setlocale(cats[op], l));
    return 1;
}

struct lrec { double d; long double ld; };

__attribute__((noipa)) void takes_d2(int k, double d)
{
    sink = k + (int)d;
}

void wide_ld(struct state *L, struct lrec *s, int k)
{
    takes_d2(k, s->d);
    trace(L, "%Lf %d\n", s->ld, k);
}

__attribute__((noinline, noclone)) int vjoin(const char *first, ...)
{
    va_list ap;
    va_start(ap, first);
    int n = 0;
    for (const char *p = first; p; p = va_arg(ap, const char *))
        n += p[0];
    va_end(ap);
    return n;
}

int strlist(struct rec *s, int k)
{
    takes_d2(k, s->d);
    return vjoin("%lld", (const char *)s, (const char *)0);
}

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
    static const double t = 120.0;
    tempo(&L, &ar, &s, &t);
    sink = next1(&L, 3) + pcallk(&L, 1, 2);
    static struct rec recs[2] = { { 1, 2.5, 7 }, { 2, 3.5, 9 } };
    wide(&L, recs, 1);
    sink = setloc(&L);
    static struct lrec lr = { 1.5, 2.5L };
    wide_ld(&L, &lr, 1);
    sink = strlist(recs, 1);
}
