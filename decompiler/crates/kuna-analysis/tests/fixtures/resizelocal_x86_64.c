/* Stack locals a `type` directive gives another width.
 *
 * gcc -O0 -g0 -fno-stack-protector -fcf-protection=none -fno-pic -fno-asynchronous-unwind-tables
 *     -nostdlib -static -Wl,-Ttext=0x401000 -Wl,-e,four -Wl,--build-id=none
 *     -o resizelocal_x86_64 resizelocal_x86_64.c
 */
typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long long u64;

__attribute__((noinline)) int cond(int v) { return v * 7 & 4; }
__attribute__((noinline)) void sink(u32 *p) { *p += 3; }

/* Four adjacent bytes that a loop updates. */
int four(int a)
{
    u8 b0 = a, b1 = a + 1, b2 = a * 3, b3 = a >> 4;
    int i;
    for (i = 0; i < 3; i++) {
        b0 += b3;
        b1 ^= b2;
        b2 += b1;
        b3 -= b0;
        if (cond(b0))
            b3 = b1;
    }
    return (b0 ^ b1 * 3) + (b2 ^ b3 * 5);
}

/* One eight-byte store over a byte, a byte, a halfword and a word. */
u32 split(u32 n)
{
    struct { u8 t, u; u16 h; u32 w; } s;
    u32 i;
    *(u64 *)&s = 0;
    for (i = 0; i < n; i++) {
        s.t += i;
        s.h += s.t;
        s.w ^= s.h;
        if (cond(i))
            s.u++;
    }
    return s.t + s.u * 3 + s.h * 5 + s.w * 7;
}

/* An eight-byte value in a loop, read again at its low byte. */
int low(u64 a)
{
    u64 v = a;
    int i;
    for (i = 0; i < 3; i++)
        if (cond(i))
            v += a;
    return (int)(v >> 8) + *(u8 *)&v;
}

/* Two words whose addresses a call takes. */
int taken(int a)
{
    u32 lo = a, hi = a * 2;
    sink(&lo);
    sink(&hi);
    return lo + hi;
}

/* A word that indexes the bytes of another local. */
int walk(u64 a)
{
    u64 v = a;
    int s = 0, i;
    for (i = 0; i < 8; i++)
        s = s * 3 + ((u8 *)&v)[i];
    return s;
}
