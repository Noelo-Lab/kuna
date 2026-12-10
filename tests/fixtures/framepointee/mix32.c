/* i386, a struct pointer overlap-checked against a local int array.
 * Build: gcc -m32 -O0 mix32.c (no -g; the image is a PIE linked at 0)
 * The stage test kuna-framepointee-mix32.xml loads the bytes from 0x1189 to
 * 0x20d0 (fill_i 0x1189, mix_ovl 0x1bdc, __x86.get_pc_thunk.ax 0x20c8); in
 * the build it was taken from, other functions sit between fill_i and mix_ovl. */
#define NI __attribute__((noinline))
NI void fill_i(int *a, int n) { for (int i = 0; i < n; i++) a[i] = i * 7 + n; }
struct mix { int id; char tag; short w; long v; };
NI long mix_ovl(struct mix *m, int n) {
    int tmp[8]; fill_i(tmp, 8);
    long s = 0;
    if ((int *)(m + n) <= tmp || tmp + 8 <= (int *)m) for (int i = 0; i < n; i++) s += m[i].id + m[i].tag + m[i].w + m[i].v;
    return s + tmp[2];
}
int main(void) { struct mix m[4] = {{1, 2, 3, 4}}; return (int)mix_ovl(m, 1); }
