/* riscv64-linux-gnu-gcc -O2 -fno-toplevel-reorder -fPIC -shared -nostdlib -ffreestanding -Wl,--build-id=none -s -o pltstub_early_riscv64.so pltstub_early_riscv64.c
 *
 * `put` stores through its `double **` what `number`, an export at a higher
 * address, returns. It calls `number` through its PLT stub, which RISC-V
 * builds as `auipc; ld; jalr`, so the callee-first plan does not see the call
 * and decompiles `put` first. */
struct value { int kind; long integer; double real; };

__attribute__((noinline)) void put(struct value *v, double **out) {
    extern double number(const struct value *);
    **out = number(v);
}

__attribute__((noinline)) double number(const struct value *v) {
    if (!v)
        return 0.0;
    return v->kind == 1 ? (double)v->integer : v->real;
}
