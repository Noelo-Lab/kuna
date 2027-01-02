__attribute__((noinline)) static unsigned adjust(unsigned value) {
    return value * 7 + 11;
}

unsigned nnMain(unsigned value) {
    if (value < 16)
        return adjust(value);
    return value - 16;
}
