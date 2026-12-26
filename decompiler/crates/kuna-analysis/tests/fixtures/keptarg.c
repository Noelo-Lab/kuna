typedef unsigned long word;

#define FN __attribute__((noinline, weak))

FN word mix(word a, word b) { return a * 31 ^ b; }
FN word keep_or_call(word a, word b) { return b == 9 ? a : mix(a, b); }
FN word keep_or_mix(word a, word b) { return b == 5 ? a : mix(a, b); }
FN word *store_or_call(word *p, word n)
{
    if (n) {
        *p = n;
        return p;
    }
    return (word *)mix((word)p, 0);
}
FN word *store_only(word *p, word n)
{
    if (n)
        *p = n;
    return p;
}
FN word pass_keep_or_mix(word a, word b) { return mix(keep_or_mix(a, b), b) + 1; }
FN word pass_keep_or_call(word a, word b) { return mix(keep_or_call(a, b + 1), b) + 1; }
FN word read_keep_or_call(word a, word b) { return keep_or_call(a, b + 1) * 3 ^ b; }
FN word read_store_or_call(word *p, word n) { return *store_or_call(p, n) ^ n; }
FN word read_store_only(word *p, word n) { return *store_only(p, n) ^ n; }

void _start(void) {}
