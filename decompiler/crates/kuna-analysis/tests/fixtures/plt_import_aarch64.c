/* main calls strfry, an import no prototype table lists, through its AArch64
 * PLT stub (adrp x16; ldr x17; add x16; br x17), which jumps through strfry's
 * GOT slot. The program has its own _start, so strfry is its only import.
 * Build: aarch64-linux-musl-gcc -O0 -g0 -nostdlib -shared -fPIC -o libplt_import_stub.so plt_import_aarch64_stub.c
 *        aarch64-linux-musl-gcc -O0 -g0 -nostdlib -no-pie -Wl,-z,max-page-size=4096 -o plt_import_aarch64 plt_import_aarch64.c -L. -lplt_import_stub
 *        aarch64-linux-musl-strip --strip-debug plt_import_aarch64
 * plt_import_aarch64_bti_pac is the same program linked with BTI and PAC PLT
 * entries (bti c; adrp; ldr; add; autia1716; br x17):
 *        aarch64-linux-musl-gcc -O0 -g0 -mbranch-protection=standard -nostdlib -no-pie -Wl,-z,max-page-size=4096 -Wl,-z,pac-plt -o plt_import_aarch64_bti_pac plt_import_aarch64.c -L. -lplt_import_stub
 *        aarch64-linux-musl-strip --strip-debug plt_import_aarch64_bti_pac
 * plt_import_aarch64_lld_pauth is linked with lld's PAuth ABI entry (adrp; ldr;
 * add; braa x17, x16), whose slot offset is not zero (clang 22, LLD 21.1.8, run as
 * `zig ld.lld`):
 *        clang --target=aarch64-linux-pauthtest -O0 -g0 -ffreestanding -fPIC -c -o stub.o plt_import_aarch64_stub.c
 *        zig ld.lld -m aarch64linux -shared -z max-page-size=4096 -o libplt_import_stub.so stub.o
 *        clang --target=aarch64-linux-pauthtest -O0 -g0 -ffreestanding -c -o prog.o plt_import_aarch64.c
 *        zig ld.lld -m aarch64linux -z max-page-size=4096 -z pac-plt --dynamic-linker=/lib/ld-musl-aarch64.so.1 -o plt_import_aarch64_lld_pauth prog.o -L. -lplt_import_stub
 *        llvm-strip --strip-debug plt_import_aarch64_lld_pauth */
extern char *strfry(char *);

int main(void) {
    char s[] = "abc";
    return *strfry(s);
}

void _start(void) {
    long status = main();
    register long x0 __asm__("x0") = status;
    register long x8 __asm__("x8") = 93;
    __asm__ volatile("svc #0" : : "r"(x0), "r"(x8));
    for (;;) {
    }
}
