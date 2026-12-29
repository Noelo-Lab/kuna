/* gcc -O2 -fPIC -shared -nostdlib -Wl,-z,lazy,--build-id=none -o pltstub_convert_x86_64.so pltstub_convert_x86_64.c && strip pltstub_convert_x86_64.so */
struct tv { long sec, usec; };

__attribute__((noinline)) long tv_diff(const struct tv *a, const struct tv *b)
{
    if (a->sec < b->sec || (a->sec == b->sec && a->usec < b->usec))
        return -tv_diff(b, a);
    return (a->sec - b->sec) * 1000000 + a->usec - b->usec;
}

extern int gettimeofday(struct tv *, void *);

__attribute__((noinline)) long tv_age(const struct tv *a)
{
    struct tv now;
    gettimeofday(&now, 0);
    return tv_diff(&now, a);
}

long tv_old(const struct tv *a, long limit)
{
    return tv_age(a) > limit;
}
