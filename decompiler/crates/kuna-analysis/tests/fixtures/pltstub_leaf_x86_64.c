/* A shared object that calls its own exports through their PLT stubs, where no export reads an
 * integer argument register: `answer` takes nothing and calls nothing; `ask` takes nothing but
 * calls `answer`; `half` reads only its floating-point argument register; `first` reads only its
 * stack argument, a record passed in memory; `shut` hands its argument register to the kernel and
 * reads it nowhere else.
 * Build (zig 0.16.0): zig cc -target x86_64-linux-gnu.2.38 -O2 -fPIC -shared -fsemantic-interposition \
 *            -fno-sanitize=undefined -Wl,-z,now -Wl,-S -o pltstub_leaf_x86_64.so pltstub_leaf_x86_64.c */
struct big { long a, b, c; };

__attribute__((noinline)) int answer(void) { return 7; }
__attribute__((noinline)) int ask(void) { return answer() + 1; }
__attribute__((noinline)) double half(double x) { return x * 0.5; }
__attribute__((noinline)) long first(struct big s) { return s.a; }
__attribute__((noinline)) long shut(long fd)
{
    long r;
    __asm__ volatile("syscall" : "=a"(r) : "0"(3L), "D"(fd) : "rcx", "r11", "memory");
    return r;
}

int call_all(struct big s, double d)
{
    return answer() + ask() + (int)half(d) + (int)first(s) + (int)shut(0);
}
