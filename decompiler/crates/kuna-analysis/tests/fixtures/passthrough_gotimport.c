/* The installer stores an imported function into a hook, loading the import's
 * address from its GOT slot as a -fPIE build does, and a later call goes
 * through the hook. (-fPIC would reach the hook through a GOT load that ld
 * relaxes to an immediate, which leaves the hook's address in rax at the
 * installer's return, so the hook would count as escaping.) Built, with a
 * stub libc.so.6 defining only free, by
 *   x86_64-linux-musl-gcc -O2 -fPIE -fno-stack-protector -fcf-protection=none \
 *     -fno-asynchronous-unwind-tables -nostdlib -no-pie \
 *     -Wl,-z,max-page-size=4096 -o passthrough_gotimport_x86_64 \
 *     passthrough_gotimport.c libc.so.6
 *   x86_64-linux-musl-strip --strip-debug passthrough_gotimport_x86_64
 * where the stub is
 *   x86_64-linux-musl-gcc -O2 -fPIC -nostdlib -shared -Wl,-soname,libc.so.6 \
 *     -o libc.so.6 passthrough_gotimport_stub.c
 */
extern void free(void *);
void (*runtime_hook)(void *);
__attribute__((noipa)) void init_hooks(void) { runtime_hook = free; }
__attribute__((noipa)) void use_hook(char *p) { runtime_hook(p); p[0] = 1; }
void _start(void) {
  init_hooks();
  use_hook(0);
  for (;;) {}
}
