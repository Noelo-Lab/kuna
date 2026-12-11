namespace api { void record(int, int); }
extern "C" unsigned long copy(char *d, const char *s, unsigned long n)
{
    __builtin_memcpy(d, s, n);
    api::record(d[0], 1);
    return __builtin_strlen(d) + n;
}
