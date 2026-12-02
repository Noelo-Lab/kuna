extern void *alloc(unsigned long);
extern void ext_fill4(void *, unsigned long, int, unsigned long);

void *sample(void)
{
    void *p = alloc(64);
    if (p)
        ext_fill4(p, 64, 0, 64);
    return p;
}

void *pass(void *p)
{
    ext_fill4(p, 64, 0, 64);
    return p;
}

extern int *counter;

int escaped(void)
{
    int x;
    ext_fill4(&x, 64, 0, 64);
    x++;
    *counter = 0;
    return x;
}

extern int vlog(const char *, __builtin_va_list);
extern void *shared;

int logwrap(const char *fmt, ...)
{
    __builtin_va_list ap;
    __builtin_va_start(ap, fmt);
    int r = vlog(fmt, ap);
    __builtin_va_end(ap);
    if (r)
        ext_fill4(shared, 64, 0, 64);
    return r;
}
