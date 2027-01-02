// Benchmark-only: nested branches, a loop and an inlineable helper.
static unsigned step(unsigned value) {
    if (value & 1)
        return value * 3 + 1;
    return value >> 1;
}

__attribute__((noinline)) static unsigned fold(unsigned value, unsigned limit) {
    unsigned total = 0;
    while (limit--) {
        if (value == 1)
            break;
        value = step(value);
        if (value > 1000)
            total ^= value;
        else
            total += value;
    }
    return total;
}

unsigned nnMain(unsigned value) {
    if (value == 0)
        return 0;
    if (value < 32)
        return fold(value, 8);
    return fold(value, 16) ^ step(value);
}
