/* Indexes whose constant a compiler folds into the stack address, so that the address lies in the
   local before the array, and a local whose low byte holds nothing.
     clang -O1 -g0 -nostdlib -static -fno-pic -fno-stack-protector -fno-asynchronous-unwind-tables \
       -fcf-protection=none -Wl,--build-id=none,-z,norelro,-z,max-page-size=4096 -o resizeindex_x86_64 resizeindex_x86_64.c
     objcopy -R .comment resizeindex_x86_64 */
__attribute__((noinline, optnone)) int cond(int v) { return (v * 7 + 3) >> 2 & 1; }
__attribute__((noinline, optnone)) void fill(volatile char *p, int n) { for (int i = 0; i < n; i++) p[i] += i; }
volatile long seen;
__attribute__((noinline, optnone)) void use(long v) { seen = v; }

int folded(int n, int m) {
  struct { int a, c; short t[8]; } s;
  long i = (m & 3) + 2;
  s.a = n; s.c = m;
  fill((char *)s.t, 16);
  use(i);
  if (cond(n)) s.c += s.a; else s.a ^= i;
  use(i);
  return s.a + s.c * 3 + s.t[i - 2];
}

int shifted(int n, int m) {
  struct { int a, c; short t[8]; } s;
  long i = (m & 3) + 2;
  s.a = n; s.c = m;
  fill((char *)s.t, 16);
  s.t[i - 2] += n; s.t[i - 1] -= n;
  if (cond(s.a)) s.c += s.a;
  return s.a + s.c + s.t[i - 2];
}

__attribute__((optnone)) int within(int n) {
  struct { char b[8]; int t[2]; } s;
  for (int i = 0; i < 8; i++) s.b[i] = n + i;
  fill((char *)s.t, 4);
  return s.b[7] ^ s.b[0] ^ s.b[3] ^ s.t[1];
}

__attribute__((optnone)) unsigned low(unsigned a) {
  unsigned v = a << 8;
  if (cond(a)) v += 0x300;
  return v;
}

void _start(void) { for (;;) seen = folded(1, 2) + shifted(3, 4) + within(5) + low(6); }
