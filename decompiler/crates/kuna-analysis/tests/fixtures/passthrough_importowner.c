/* Three hooks that a setter may replace start as an import. `free` and `perror` are named only by
 * their hooks' words. perror is the C library's, by its version. free has none, so it is some other
 * library's, whose argument no built-in signature states. Nothing declares lib_put, whose result
 * put_now uses; init_put stores perror in its hook. Built by clang 22.1.2 and LLD 21.1.8 with
 *   F="--target=x86_64-linux-gnu -O2 -fPIC -shared -nostdlib -fuse-ld=lld -fcf-protection=none \
 *      -fno-asynchronous-unwind-tables -Wl,--build-id=none -Wl,-z,max-page-size=4096"
 *   echo 'GLIBC_2.2.5 { perror; lib_note; lib_put; };' > libc.map
 *   echo 'void perror(const char *s) {} void lib_note(void) {} int lib_put(const char *s) { return 0; }' | \
 *     clang $F -fno-builtin -Wl,-soname,libc.so.6,--version-script,libc.map -x c - -o libc.so.6
 *   echo 'void free(void *p) {}' | clang $F -fno-builtin -Wl,-soname,libpool.so -x c - -o libpool.so
 *   clang $F -o passthrough_importowner_x86_64.so passthrough_importowner.c -x none libc.so.6 libpool.so */
extern void free(void *);
extern void perror(const char *);
extern int lib_put(const char *);
extern void lib_note(void);
static void (*do_free)(void *) = free;
static void (*do_report)(const char *) = perror;
static void (*do_put)(const char *) = (void (*)(const char *))lib_put;
void set_hooks(void (*f)(void *), void (*r)(const char *), void (*p)(const char *)) {
  do_free = f;
  do_report = r;
  do_put = p;
}
void drop(void *p) { if (p) { do_free(p); lib_note(); } }
void report(const char *s) { if (s) { do_report(s); lib_note(); } }
void init_put(void) { do_put = perror; lib_note(); }
int put_now(const char *s) { return lib_put(s) + 1; }
void put(const char *s) { if (s) { do_put(s); lib_note(); } }
