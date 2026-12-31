/* Hooks a library's user may replace, each called in a function whose own argument is still in its
 * register, as jansson's jsonp_free calls do_free. drop, drop_then and report_if pass it. fire_noargs
 * does not, but the program holds free there, as it does in do_free. fixed_drop passes it through a
 * word nothing replaces. tick takes nothing, nothing in the image declares lib_note, and note_level
 * reads one of the two arguments log_if passes, which only its body says. Only the word of do_free
 * names free, and perror has a GOT slot too, but no PLT stub. Built, for T = x86_64 and aarch64, by clang 22.1.2 and LLD 21.1.8 with
 *   F="--target=$T-linux-gnu -O2 -fPIC -shared -nostdlib -fuse-ld=lld -fcf-protection=none \
 *      -fno-asynchronous-unwind-tables -Wl,--build-id=none -Wl,-z,max-page-size=4096"
 *   echo 'void free(void *p) {} void lib_note(void) {} void perror(const char *s) {}' | \
 *     clang $F -fno-builtin -Wl,-soname,libc.so.6 -x c - -o libc.so.6
 *   clang $F -o passthrough_setterhook_$T.so passthrough_setterhook.c -x none libc.so.6
 * (without -fcf-protection for aarch64). The stub gives both imports the type of a function, as a
 * link against the real library does.
 */
extern void free(void *);
extern void lib_note(void);
extern void perror(const char *);
static int ticks;
long level;
__attribute__((noinline)) static void tick(void) { ticks++; }
__attribute__((noinline)) static void note_level(long l, long unread) { level = l; }
static void (*do_free)(void *) = free;
static void (*do_tick)(void) = tick;
static void (*do_note)(void) = lib_note;
static void (*do_report)(const char *) = perror;
static void (*do_plain)(void) = (void (*)(void))free;
static void (*do_log)(long, long) = note_level;
static void (*volatile do_fixed)(void *) = free;
void set_hooks(void (*f)(void *), void (*t)(void), void (*n)(void), void (*r)(const char *),
               void (*p)(void), void (*l)(long, long)) {
  do_free = f;
  do_tick = t;
  do_note = n;
  do_report = r;
  do_plain = p;
  do_log = l;
}
void (*default_report(void))(const char *) { return perror; }
void drop(void *p) {
  if (p) do_free(p);
}
void drop_then(void *p) {
  if (p) {
    do_free(p);
    lib_note();
  }
}
void tick_if(long a) {
  if (a) do_tick();
}
void note_if(long a) {
  if (a) do_note();
}
void report_if(const char *s) {
  if (s) do_report(s);
}
void fire_noargs(long a) {
  if (a) {
    do_plain();
    lib_note();
  }
}
void log_if(long a, long b) {
  if (a) do_log(a, b);
}
void fixed_drop(void *p) {
  if (p) do_fixed(p);
}
