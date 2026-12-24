/* riscv64-linux-gnu-gcc -O2 -fno-toplevel-reorder -fPIC -shared -nostdlib -ffreestanding -Wl,--build-id=none -s -o pltstub_early_riscv64.so pltstub_early_riscv64.c
 *
 * `put` stores through its `double **` what `number`, an export at a higher
 * address, returns. It calls `number` through its PLT stub from a case of a
 * `switch`, a call the call graph does not have. `both` and `twice` lie in
 * `.init`, below the stubs, so the callee-first plan starts there: it
 * decompiles `put` first, then `number`, then the stub of `number`. */
extern void put(long v, long **out, int format);

__attribute__((section(".init"))) void both(long v, long **out, int format) {
    put(v, out, format);
    put(v + 1, out + 1, format);
}

__attribute__((section(".init"))) double twice(long v) {
    extern double number(long);
    return number(v) * 2.0;
}

__attribute__((noinline)) void put(long v, long **out, int format) {
    extern double number(long);
    switch (format) {
    case 'a': **out = v; break;
    case 'b': **out = v + 9; break;
    case 'c': **(double **)out = number(v); break;
    case 'd': **out = v * 3; break;
    case 'e': **out = v - 5; break;
    case 'f': **out = v ^ 6; break;
    case 'g': **out = 0; break;
    }
}

__attribute__((noinline)) double number(long v) {
    return v ? (double)v * v : 0.0;
}
