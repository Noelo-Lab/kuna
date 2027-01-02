/* Locals the C declares wider than the bytes their Symbols own, as the next byte starts another one.
     gcc -O1 -g0 -nostdlib -static -fno-pie -no-pie -fno-stack-protector -fno-asynchronous-unwind-tables \
       -fcf-protection=none -Wl,--build-id=none,-z,norelro,-z,max-page-size=4096 -o resizewide_x86_64 resizewide_x86_64.c
     objcopy -R .comment resizewide_x86_64 */
#define KEEP __attribute__((noipa, optimize("O0")))
KEEP void fill(void *p, int n) { for (int i = 0; i < n; i++) ((volatile char *)p)[i] += i; }
KEEP int cond(int v) { return (v * 7 + 3) >> 2 & 1; }

/* The address of all eight bytes goes to `fill`, and the second byte is read by itself. */
KEEP int second(int n, int m) {
  union { unsigned long q; unsigned char b[8]; } u;
  fill(&u, 8);
  u.q = m;
  return n ^ u.b[1] * 3;
}

/* The halves of `q` are written apart between uses of the whole. */
__attribute__((noipa)) int halves(int n, int m) {
  unsigned long q = (unsigned long)(unsigned)n << 32 | (unsigned)m;
  unsigned *h = (unsigned *)&q;
  int c = n;
  fill(&q, 8);
  h[1] ^= c;
  if (cond(c)) h[0] += m;
  c -= (int)(q >> 16);
  return c + (int)q;
}

/* `halves` beside eight locals of their own. */
__attribute__((noipa)) int many(int n, int m) {
  volatile int a = n, b = m, c = n + m, d = n - m, e = n ^ m, f = n | m, g = n & m, i = n * m;
  unsigned long q = (unsigned long)(unsigned)n << 32 | (unsigned)m;
  unsigned *h = (unsigned *)&q;
  fill(&q, 8);
  h[1] ^= n;
  if (cond(n)) h[0] += m;
  return a + b + c + d + e + f + g + i - (int)(q >> 16) + (int)q;
}

void _start(void) { for (;;) halves(second(1, 2), many(3, 4)); }
