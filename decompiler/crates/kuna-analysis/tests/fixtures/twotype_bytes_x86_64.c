/* `level` is a float to `doubled` and the unsigned int of its bits to `bits`
 * and `set_bits`, as libtiff reads `Fltsize`; `handler` is a function pointer
 * to `fire`, which calls through it, and an integer to `set_handler`, which
 * stores one, `armed`, which compares it with zero, and `tag`, which shifts
 * it, as libtiff reads `_TIFFerrorHandler`. No one declaration of either is
 * right for every function that uses it.
 * Build: zig cc -target x86_64-linux-musl -O2 -g0 -nostdlib -fno-sanitize=undefined -o twotype_bytes_x86_64 twotype_bytes_x86_64.c */
typedef int (*handler_t)(int);

float level = 1.5f;
handler_t handler;

__attribute__((noinline)) float doubled(void) {
    return level + level;
}

__attribute__((noinline)) unsigned bits(void) {
    unsigned u;
    __builtin_memcpy(&u, &level, 4);
    return u / 3;
}

__attribute__((noinline)) void set_bits(unsigned u) {
    __builtin_memcpy(&level, &u, 4);
}

__attribute__((noinline)) void set_handler(handler_t h) {
    handler = h;
}

__attribute__((noinline)) int fire(int x) {
    return handler(x + 1) * 3;
}

__attribute__((noinline)) int armed(void) {
    return handler != 0;
}

__attribute__((noinline)) unsigned long tag(void) {
    unsigned long v;
    __builtin_memcpy(&v, &handler, 8);
    return v >> 4;
}

__attribute__((noinline)) int twice(int x) {
    return 2 * x;
}

int main(void) {
    set_bits(0x40400000u);
    set_handler(twice);
    return (int)doubled() + (int)bits() + fire(3) + armed() + (int)tag();
}

void _start(void) {
    main();
    for (;;) {
    }
}
