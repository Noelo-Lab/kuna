/* A double result one caller copies out byte by byte, as lua's string.pack does with luaL_checknumber.
   gcc 11.4 (Ubuntu 22.04): gcc -O2 -mavx2 -fno-optimize-sibling-calls -o floatrefuse_gcc_O2_avx2 floatrefuse.c   (not stripped) */
#define NI __attribute__((noinline))
volatile double tab[8];
volatile double dsink;
NI void fail(int i) { tab[0] = i; }
NI void push(double d) { dsink = d; }
NI double tonum(int i, int *ok) { double d = tab[i]; *ok = d == d; return d; }
NI double getnum(int i) { int ok; double d = tonum(i, &ok); if (!ok) fail(i); return d; }
NI void scaled(int i) { push(getnum(i) * 0.0174); }
static void copybytes(unsigned char *dest, const unsigned char *src, int size, int big) {
  if (big) { src += size - 1; while (size-- != 0) *(dest++) = *(src--); }
  else { while (size-- != 0) *(dest++) = *(src++); }
}
union ftypes { float f; double d; unsigned char buff[40]; };
NI void packed(unsigned char *out, int size, int i, int big) {
  union ftypes u;
  double n = getnum(i);
  if (size == 4) u.f = (float)n;
  else u.d = n;
  copybytes(out, u.buff, size, big);
}
int main(int argc, char **argv) {
  unsigned char buf[8];
  scaled(argc);
  packed(buf, argc > 3 ? 4 : 8, argc, argc > 2);
  return buf[0];
}
