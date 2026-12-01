typedef __SIZE_TYPE__ size_t;
extern size_t strlen(const char *);
extern int unknown(int);

void constant_unknown(void) { (void)unknown(42); }

static volatile int seen;
__attribute__((noinline)) int local_target(int x) { seen = x; return x; }
void through_local(int x) { (void)local_target(x); }

size_t saved(const char * volatile s) {
    const char *original = s;
    s = "changed";
    return strlen(original);
}

size_t untouched(const char *s) { return strlen(s); }
size_t seventh(long a, long b, long c, long d, long e, long f, const char *s) {
    seen = (int)(a + b + c + d + e + f);
    return strlen(s);
}
size_t checked(const char *s) {
    if (!s) __builtin_trap();
    return strlen(s);
}

#if defined(__x86_64__)
extern int getc(void *);
void consume_line(void *stream) {
    while (getc(stream) != 10) {}
}
#endif

#if defined(__powerpc__)
void index_read(const char *s, volatile unsigned char *table) {
    register unsigned value __asm__("r9") = table[strlen(s)];
    __asm__ volatile ("" : : "r"(value));
}
#endif
