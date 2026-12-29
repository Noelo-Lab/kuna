/* Fixture for `signedchar` (p9_emit/kuna_signedchar.rs): signed bytes on a
 * target whose plain `char` is unsigned (AArch64 Linux and Android), and the same
 * code built for Apple arm64, whose plain `char` is signed.
 *
 *   hash_bytes  FNV-1a over `signed char`: `ldrsb` sign-extends each byte into
 *               the 64-bit hash
 *   byte_at     a sign-extended byte returned as an `int`
 *   high_clear  a "high bit clear" test: `sxtb` and a signed compare with 0
 *   less        two signed bytes compared
 *   quarter     a signed byte shifted arithmetically
 *   below       a signed byte compared with a negative constant
 *   count_a     text: plain `char` compared for equality only
 *
 * Built with the Android NDK r29 clang 21.0.0 and its ld.lld:
 *   clang --target=aarch64-linux-android21 -O2 -fPIC -fno-asynchronous-unwind-tables \
 *     -c signedchar.c -o s.o
 *   ld.lld -shared -z max-page-size=0x1000 --build-id=none s.o -o signedchar_aarch64.so
 * and with Apple clang 21.0.0 (clang-2100.5.3.3, MacOSX SDK 27.3):
 *   clang -O2 -arch arm64 -mmacosx-version-min=12.0 -fno-stack-protector \
 *     -fno-asynchronous-unwind-tables -dynamiclib \
 *     -Wl,-install_name,@rpath/signedchar.dylib signedchar.c -o signedchar_macho_arm64.dylib
 */
typedef unsigned long u64;

u64 hash_bytes(const signed char *p, int n) {
    u64 h = 0xcbf29ce484222325UL;
    for (int i = 0; i < n; i++)
        h = (h ^ (u64)(long)p[i]) * 0x100000001b3UL;
    return h;
}

int byte_at(const signed char *p, long i) {
    return p[i];
}

int high_clear(const unsigned char *p) {
    if ((signed char)p[0] >= 0)
        return p[0];
    return -1;
}

int less(const signed char *p, const signed char *q) {
    return *p < *q ? 3 : 5;
}

int quarter(const signed char *p) {
    return *p >> 2;
}

int below(const signed char *p) {
    return *p < -100 ? 1 : 2;
}

int count_a(const char *s) {
    int n = 0;
    for (; *s; s++)
        if (*s == 'a')
            n++;
    return n;
}
