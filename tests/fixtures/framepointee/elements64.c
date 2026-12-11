/* Windows x64, an int * overlap-checked against a local int array; the
 * overlap path copies with an inlined byte memmove.
 * Build: clang 21, --target=x86_64-pc-windows-msvc -O2 -fno-builtin, linked by
 * lld-link with mainCRTStartup as the entry and no default libraries.
 * The stage test kuna-framepointee-elements64.xml loads .text at 0x140001000
 * and .rdata at 0x140002000 (fill_i 0x140001000, ovl_same 0x1400010b0). */
typedef __SIZE_TYPE__ size_t;
static void *my_memmove(void *d, const void *s, size_t n) {
    unsigned char *a = d; const unsigned char *b = s;
    if (a < b) while (n--) *a++ = *b++; else while (n--) a[n] = b[n];
    return d;
}
__attribute__((noinline)) void fill_i(int *a, int n) { for (int i = 0; i < n; i++) a[i] = i * 7 + n; }
__attribute__((noinline)) int ovl_same(int *dst, int n) {
    int tmp[32]; fill_i(tmp, 32);
    if (dst + n <= tmp || tmp + 32 <= dst) { for (int i = 0; i < n; i++) dst[i] += tmp[i & 31]; }
    else my_memmove(dst, tmp, (size_t)n * 4);
    return dst[0];
}
int main(int argc, char **argv) { int a[64]; fill_i(a, 64); return ovl_same(a, argc + 8); }
int mainCRTStartup(void) { return main(1, 0); }
