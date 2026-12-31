/* `hidden` is reached by nothing here. Its first packet starts with another
   instruction than those of the functions it otherwise looks like. */
typedef unsigned long long u64;
void put(char *s);
void wipe(char *s);
void clear(char *s, int c, unsigned n);
void format(char *s, unsigned n, int a, int b, u64 t, int e);
#define PLAIN(n) \
  __attribute__((noinline)) static int plain##n(int a) { \
    char s[0x400]; \
    wipe(s); \
    put(s); \
    return a + n; \
  }
PLAIN(1)
PLAIN(2)
PLAIN(3)
PLAIN(4)
PLAIN(5)
PLAIN(6)
PLAIN(7)
PLAIN(8)
PLAIN(9)
PLAIN(10)
PLAIN(11)
PLAIN(12)
PLAIN(13)
PLAIN(14)
PLAIN(15)
PLAIN(16)
PLAIN(17)
PLAIN(18)
PLAIN(19)
PLAIN(20)
PLAIN(21)
PLAIN(22)
PLAIN(23)
PLAIN(24)
__attribute__((used)) static void hidden(int a, int b, u64 t, int e) {
  char s[0x400];
  clear(s, 0, 0x400);
  format(s, 0x400, a, b, t, e);
  put(s);
}
int all(int a) {
  a += plain1(a);
  a += plain2(a);
  a += plain3(a);
  a += plain4(a);
  a += plain5(a);
  a += plain6(a);
  a += plain7(a);
  a += plain8(a);
  a += plain9(a);
  a += plain10(a);
  a += plain11(a);
  a += plain12(a);
  a += plain13(a);
  a += plain14(a);
  a += plain15(a);
  a += plain16(a);
  a += plain17(a);
  a += plain18(a);
  a += plain19(a);
  a += plain20(a);
  a += plain21(a);
  a += plain22(a);
  a += plain23(a);
  a += plain24(a);
  return a;
}
