/* `relay` only hands its argument to a hook, and calls to it are the caller's one use of its own:
 * directly in `call`, and in `call_fixed` through a pointer that nothing replaces. Built by clang
 * 22.1.2 and LLD 21.1.8 with
 *   F="--target=x86_64-linux-gnu -O2 -fPIC -shared -nostdlib -fuse-ld=lld -fcf-protection=none \
 *      -fno-asynchronous-unwind-tables -Wl,--build-id=none -Wl,-z,max-page-size=4096"
 *   echo 'void free(void *p) {} void lib_note(void) {}' | \
 *     clang $F -fno-builtin -Wl,-soname,libc.so.6 -x c - -o libc.so.6
 *   clang $F -o passthrough_hookwrapper_x86_64.so passthrough_hookwrapper.c -x none libc.so.6 */
extern void free(void *);
extern void lib_note(void);
static void (*do_free)(void *) = free;
void set_free(void (*f)(void *)) { do_free = f; }
__attribute__((noinline)) static void relay(void *p) {
  do_free(p);
  lib_note();
}
static void (*volatile fixed)(void *) = relay;
void call(void *p) {
  if (p) {
    relay(p);
    lib_note();
  }
}
void call_fixed(void *p) {
  if (p) {
    fixed(p);
    lib_note();
  }
}
