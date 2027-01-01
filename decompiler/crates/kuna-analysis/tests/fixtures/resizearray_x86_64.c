/* An array of four-byte records beside a local a `type` directive resizes. Its extent comes from
   the accesses: the first field is a halfword, and the index of `before` has its constant folded
   into the stack address.
     gcc -O1 -g0 -nostdlib -static -fno-pie -no-pie -fno-stack-protector -fno-asynchronous-unwind-tables \
       -fcf-protection=none -Wl,--build-id=none,-z,norelro,-z,max-page-size=4096 -o resizearray_x86_64 resizearray_x86_64.c
     objcopy -R .comment resizearray_x86_64 */
#define KEEP __attribute__((noipa, optimize("O0")))
struct record { short x; unsigned char y, z; };
volatile long seen;
KEEP int cond(int v) { return (v * 7 + 3) >> 2 & 1; }
KEEP void fill(void *p, int n) { for (int i = 0; i < n; i++) ((volatile char *)p)[i] += i; }
KEEP void use(long v) { seen = v; }

KEEP int record(int n, int m) {
  struct record t[4];
  int c = m;
  long i = m & 3;
  fill(t, 16);
  if (cond(n)) c += n;
  t[i].y = n; t[i].x += m;
  use(i);
  return c * 3 + t[i].z + t[i].x;
}

__attribute__((noipa)) int before(int n, int m) {
  struct { int a, c; struct record t[4]; } s;
  long i = (m & 3) + 1;
  s.a = n; s.c = m;
  fill(s.t, 16);
  use(i);
  if (cond(n)) s.c += s.a;
  s.t[i - 1].y = n; s.t[i - 1].x += m;
  use(i);
  return s.a + s.c * 3 + s.t[i - 1].z + s.t[i - 1].x;
}

void _start(void) { for (;;) seen = record(1, 2) + before(3, 4); }
