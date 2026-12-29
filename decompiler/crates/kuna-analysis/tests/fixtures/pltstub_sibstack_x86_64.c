/* A shared object that calls its own exports through their PLT stubs, where an export hands its own
 * stack arguments on in place with a sibling call: `fs` jumps to `g@plt`, and `g` reads `s` from
 * the stack; `fs`'s own body reads no stack slot.
 * Build (GCC 14.2.0): x86_64-linux-musl-gcc -O2 -fPIC -shared -nostdlib -Wl,-z,now \
 *            -o pltstub_sibstack_x86_64.so pltstub_sibstack_x86_64.c */
struct big { long a, b, c; };
long sink;
__attribute__((noinline)) long g(struct big s) { return s.a + s.c; }
__attribute__((noinline)) long fs(long a, struct big s) { sink = a; return g(s); }
long call_fs(long a, struct big s) { return fs(a, s) + 1; }
