/* A hidden IFUNC called through the PLT: the linker gives the calls an
   R_X86_64_IRELATIVE slot, and no symbol names their PLT stub.

   zig 0.16.0 (clang and LLD 21.1.8):
     zig cc -target x86_64-linux-gnu -O0 -fPIC -fno-sanitize=undefined -shared \
         -nostdlib -Wl,--build-id=none -o ifunc_plt_x86_64.so ifunc_plt.c */
int f_impl(int x) { return x + 1; }
int (*resolve_f(void))(int) { return f_impl; }
__attribute__((visibility("hidden"))) int f(int) __attribute__((ifunc("resolve_f")));
int g(int x) { return f(x) * 2; }
int h(int x) { return f(x) - 3; }
