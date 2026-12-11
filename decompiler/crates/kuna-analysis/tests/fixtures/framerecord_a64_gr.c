extern void ext_fill4(void *, unsigned long, int, unsigned long);
extern int vlog(const char *, __builtin_va_list);
extern void *shared;

int logcopy(const char *fmt, ...)
{
    __builtin_va_list ap;
    __builtin_va_start(ap, fmt);
    int r = vlog(fmt, ap);
    __builtin_va_end(ap);
    if (r)
        ext_fill4(shared, 64, 0, 64);
    return r;
}
