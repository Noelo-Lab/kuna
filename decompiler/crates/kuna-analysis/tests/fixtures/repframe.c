/* Fixture for `repstring frame`: rep movs/stos into the function's own frame.
   gcc -O2 -fno-pic -fcf-protection=none -fno-stack-protector -c repframe.c -o repframe_x86_64.o
   ld -e zero_set -o repframe_x86_64 repframe_x86_64.o                      (gcc 11.4, GNU ld 2.38) */
#define STOS(p, n, v) __asm__ volatile("rep stosq" : "+D"(p), "+c"(n) : "a"(v) : "memory")
#define STOSB(p, n, v) __asm__ volatile("rep stosb" : "+D"(p), "+c"(n) : "a"(v) : "memory")
#define MOVS(d, s, n) __asm__ volatile("rep movsq" : "+D"(d), "+S"(s), "+c"(n) : : "memory")
__attribute__((noinline)) long sum8(const long *a) { long r = 0; for (int i = 0; i < 8; i++) r = r * 31 + a[i]; return r; }
/* memset(&a, 0, sizeof a); a[3] = x; */
long zero_set(long x) { long a[8], *p = a; unsigned long n = 8; STOS(p, n, 0L); a[3] = x; return sum8(a) ^ x; }
/* Slots written before the fill and read after it read the fill. */
long refill(long x) { long a[8], *p = a; unsigned long n = 8; a[1] = x; a[5] = x + 1; STOS(p, n, 7L); return a[1] * 3 + a[5] + (p - a); }
/* A value read before the fill keeps what it read. */
long before(long x) { long a[8], *p = a; unsigned long n = 8; a[3] = x; long y = a[3]; STOS(p, n, 0L); return y * 5 + a[3] + sum8(a); }
/* A fill of the first half leaves the second. */
long half(long x) { long a[8], *p = a; unsigned long n = 8; STOS(p, n, x); p = a; n = 4; STOS(p, n, 0L); return a[2] + a[6] * 3 + sum8(a); }
/* struct copy: s = *src; s.a[2] += k; */
long copy_read(const long *src, long k) { long a[8], *d = a; const long *s = src; unsigned long n = 8; a[2] = 9; MOVS(d, s, n); a[2] += k; return sum8(a) + a[1]; }
/* Copy between two locals. */
long local_copy(long x) { long a[8], b[8], *d = b; const long *s = a; unsigned long n = 8; for (int i = 0; i < 8; i++) a[i] = x + i; MOVS(d, s, n); return sum8(b) + b[3]; }
/* A fill inside a loop. */
long in_loop(int k) { long r = 0; for (int i = 0; i < k; i++) { long a[8], *p = a; unsigned long n = 8; a[0] = i; STOS(p, n, (long)i); a[i & 7] += 1; r += sum8(a) + a[0]; } return r; }
/* A byte fill in the middle of a buffer. */
long bytes(long x) { char c[32], *p = c + 5; unsigned long n = 19; for (int i = 0; i < 32; i++) c[i] = (char)(x + i); STOSB(p, n, 0x41); long r = 0; for (int i = 0; i < 32; i++) r = r * 7 + c[i]; return r; }
