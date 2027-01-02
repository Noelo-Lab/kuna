/* Stack locals beside an array or behind a wider store, for a `type` directive.
 *
 * gcc -O0 -g0 -fno-stack-protector -fcf-protection=none -fno-pic -fno-asynchronous-unwind-tables
 *     -nostdlib -static -Wl,-Ttext=0x401000 -Wl,-e,next -Wl,--build-id=none
 *     -o resizenext_x86_64 resizenext_x86_64.c
 */
__attribute__((noinline)) void fill(void *p, int n)
{
    int i;
    for (i = 0; i < n; i++)
        ((char *)p)[i] += i;
}

/* The local after an array is passed by its address, which is where the array ends. */
long next(int n)
{
    struct { int a; long x; } s;
    s.a = n;
    s.x = n;
    fill(&s.a, 4);
    fill(&s.x, 8);
    return s.a + s.x;
}

/* The bytes a loop indexes lie before another array. */
int before(int n)
{
    struct { unsigned char b[8]; int t[2]; } s;
    int i;
    for (i = 0; i < 8; i++)
        s.b[i] = n + i;
    fill(s.t, 4);
    return s.b[0] ^ s.b[3] ^ s.b[7] ^ s.t[1];
}

/* A halfword that starts a structure cleared by eight-byte stores. */
int family(const char *path)
{
    struct { unsigned short family; char path[108]; } a;
    __builtin_memset(&a, 0, sizeof a);
    a.family = 1;
    fill(a.path, path[0]);
    fill(&a, sizeof a);
    return a.family;
}
