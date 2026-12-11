void record(int, int) __asm__("api_record");
void flush(void) __asm__("api_flush");
void legacy() __asm__("api_legacy");

unsigned long copy(char *d, const char *s, unsigned long n)
{
    __builtin_memcpy(d, s, n);
    record(d[0], 1);
    return __builtin_strlen(d) + n;
}

int settle(int x, int y)
{
    flush();
    legacy();
    return y + 3;
}
