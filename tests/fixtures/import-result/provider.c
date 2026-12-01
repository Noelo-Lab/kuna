typedef __SIZE_TYPE__ size_t;

size_t strlen(const char *s) {
    size_t n = 0;
    while (s[n]) ++n;
    return n;
}

int memcmp(const void *a, const void *b, size_t n) {
    const unsigned char *p = a, *q = b;
    for (size_t i = 0; i < n; ++i)
        if (p[i] != q[i]) return (int)p[i] - (int)q[i];
    return 0;
}

void free(void *p) { (void)p; }
int unknown(int i) { return i; }

char *strchr(const char *s, int c) {
    while (*s && *s != (char)c) ++s;
    return *s == (char)c ? (char *)s : (char *)0;
}
