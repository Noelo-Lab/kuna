/* plt_shaped has the four instructions of an AArch64 PLT entry (adrp x16; ldr x17, [x16, #off];
 * add x16, x16, #off; br x17), but it jumps through `slot`, a pointer in .data, and no import is
 * bound to it: a static program with no dynamic section. kuna cannot read where `slot` points,
 * so the jump forwards what its caller passed, and every C render states it as taking any
 * arguments, as an import's stub.
 * Build (zig 0.16.0, clang/LLD 21.1), in this directory:
 *        zig cc -target aarch64-linux-musl -O0 -g0 -ffreestanding -fno-sanitize=undefined -nostdlib -static -no-pie -Wl,-z,max-page-size=4096 -o plt_shaped_aarch64 plt_shaped_aarch64.c */
long target(long x) { return x + 1; }
long (*slot)(long) = target;

__asm__(".text\n"
        ".globl plt_shaped\n"
        ".type plt_shaped,%function\n"
        "plt_shaped:\n"
        "    adrp x16, slot\n"
        "    ldr x17, [x16, :lo12:slot]\n"
        "    add x16, x16, :lo12:slot\n"
        "    br x17\n"
        ".size plt_shaped, .-plt_shaped\n");
extern long plt_shaped(long);

int main(void) { return (int)plt_shaped(5); }

void _start(void) {
    long status = main();
    register long x0 __asm__("x0") = status;
    register long x8 __asm__("x8") = 93;
    __asm__ volatile("svc #0" : : "r"(x0), "r"(x8));
    for (;;) {
    }
}
