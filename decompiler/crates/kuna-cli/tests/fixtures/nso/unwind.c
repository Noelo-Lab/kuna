// No call, address reference or exported name points at this leaf.
__attribute__((used, noinline)) static unsigned isolated(unsigned value) {
    return value ^ 0x55;
}

unsigned nnMain(unsigned value) {
    return value + 1;
}
