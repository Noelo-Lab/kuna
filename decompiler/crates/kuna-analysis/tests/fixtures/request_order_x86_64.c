/* `forward` tail-calls `take`, so deciding it states `take`'s prototype first;
 * `twice` calls `take` and goes on, so deciding it alone states nothing about
 * `take`, and only its own body types its argument. A session that kept what
 * `forward`'s decompile stated would answer `twice` with `take`'s types.
 * Build: zig cc -target x86_64-linux-musl -O1 -g0 -fno-sanitize=undefined -nostdlib -static -o request_order_x86_64 request_order_x86_64.c
 *        llvm-objcopy --strip-debug request_order_x86_64 */
struct item {
    int kind;
    int pad;
    long value;
};
static long total;
__attribute__((noinline)) long take(struct item *it, long base)
{
    if (it->kind == 1)
        return it->value + base;
    return base;
}
__attribute__((noinline)) long forward(struct item *it)
{
    return take(it, 7);
}
__attribute__((noinline)) long twice(struct item *it)
{
    long v = take(it, 3);
    total += v;
    return v * 2;
}
__attribute__((noinline)) long both(struct item *it)
{
    return twice(it) + forward(it);
}
void _start(void)
{
    static struct item one = {1, 0, 5};
    total = both(&one);
    for (;;) {
    }
}
