/* `mode` is read as a signed short by `quarter`, which divides it, and as an
 * unsigned short by `scaled` and `set_mode`, as libtiff's tiffcp reads
 * `compression`.
 * Build: zig cc -target x86_64-linux-musl -O2 -g0 -nostdlib -fno-sanitize=undefined -o twotype_global_x86_64 twotype_global_x86_64.c */
short mode = -2;

__attribute__((noinline)) int quarter(void) {
    return mode / 4;
}

__attribute__((noinline)) unsigned scaled(void) {
    return (unsigned short)mode / 4;
}

__attribute__((noinline)) void set_mode(short m) {
    mode = m;
}

int main(void) {
    set_mode(-8);
    return quarter() < 0;
}

void _start(void) {
    main();
    for (;;) {
    }
}
