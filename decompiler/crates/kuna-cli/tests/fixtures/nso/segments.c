const unsigned table[64] = { 3, 5, 7, 11 };
unsigned seed = 0x12345678;
unsigned totals[32];
unsigned *volatile current = &seed;

unsigned nnMain(unsigned index) {
    return totals[index & 31] += *current + table[index & 63];
}
