/* Hooks that start as `free` and that another function may be stored in, each through another way
 * the walks have to notice, and called with the caller's argument still in its register.
 * `safe`, `fixed` and `known` have no such writer. Built, for T = x86_64 and aarch64, by clang 22.1.2 and
 * LLD 21.1.8 with
 *   F="--target=$T-linux-gnu -O2 -fPIC -shared -nostdlib -fuse-ld=lld -fcf-protection=none \
 *      -fno-asynchronous-unwind-tables -Wl,--build-id=none -Wl,-z,max-page-size=4096"
 *   echo 'void free(void *p) {} int printf(const char *f, ...) { return 0; } void lib_note(void) {}' | \
 *     clang $F -fno-builtin -Wl,-soname,libc.so.6 -x c - -o libc.so.6
 *   clang $F -o passthrough_unknownwriter_$T.so passthrough_unknownwriter.c -x none libc.so.6
 * (without -fcf-protection for aarch64). */
extern void free(void *);
extern int printf(const char *, ...);
extern void lib_note(void);
extern void fill(void *);
typedef void (*rel_t)(void *);
#define NI __attribute__((noinline))
#define USE(name, slot) void name(void *p) { if (p) { (slot)(p); lib_note(); } }
struct ops { long tag; rel_t rel; long pad[2]; };
long level;
__attribute__((noinline, used)) static void note(void *p) { level = (long)p; }
static struct ops volatile first = { 1, free, { 0 } };           /* the segment's address is this object's */
USE(use_first, first.rel)
static struct ops handed = { 2, free, { 0 } };          /* its address goes to a call */
void give(void) { fill(&handed); }
USE(use_handed, handed.rel)
static struct ops pointed = { 3, free, { 0 } };         /* a data word points to it */
static struct ops *volatile word = &pointed;
void through_word(rel_t f) { word->rel = f; }
USE(use_pointed, pointed.rel)
__attribute__((visibility("protected"))) rel_t exported = free; /* another module can store there */
USE(use_exported, exported)
static rel_t plain = free;                              /* an exported setter */
void set_plain(rel_t f) { plain = f; }
USE(use_plain, plain)
static rel_t inner = free;                              /* a setter one caller hands an unknown value */
NI static void set_inner(rel_t f) { inner = f; }
void init_inner(void) { set_inner(note); }
void more_inner(rel_t f) { set_inner(f); lib_note(); }
USE(use_inner, inner)
static rel_t taken = free;                              /* a setter whose address the code takes */
NI static void set_taken(rel_t f) { taken = f; }
void init_taken(void) { set_taken(note); }
void take(void (**to)(rel_t)) { *to = set_taken; }
USE(use_taken, taken)
static rel_t loaded = free;                             /* a value the code reads from memory */
void load(rel_t *f) { loaded = *f; }
USE(use_loaded, loaded)
static rel_t cased = free;                              /* a store past a switch's table jump */
int number;
void in_a_case(int i, void **v) {
  switch (i) {
  case 0: number = 3; lib_note(); break;
  case 1: number = 7; break;
  case 2: cased = *(rel_t *)v; break;
  case 3: number = 13; lib_note(); lib_note(); break;
  case 4: number = 17; fill(v); break;
  case 5: number = 19; break;
  }
}
USE(use_cased, cased)
NI static void mark(void *p) { level = (long)p + 1; }
static rel_t armed = free;                              /* a setter called past a switch's table jump */
NI static void set_armed(rel_t f) { armed = f; }
void init_armed(void) { set_armed(note); lib_note(); set_armed(mark); }
void in_another_case(int i, rel_t f) {
  switch (i) {
  case 0: number = 23; lib_note(); break;
  case 1: number = 29; break;
  case 2: set_armed(f); lib_note(); break;
  case 3: number = 31; lib_note(); lib_note(); break;
  case 4: number = 37; fill(&number); break;
  case 5: number = 41; break;
  }
}
USE(use_armed, armed)
static rel_t safe = free;                               /* as `armed`, without that call */
NI static void set_safe(rel_t f) { safe = f; }
void init_safe(void) { set_safe(note); lib_note(); set_safe(mark); }
USE(use_safe, safe)
static rel_t local = note;                              /* only the body says what `note` takes */
void set_local(rel_t f) { local = f; }
USE(use_local, local)
static rel_t open = (rel_t)printf;                      /* variadic */
void set_open(rel_t f) { open = f; }
void reset_open(void) { open = free; }
USE(use_open, open)
static rel_t volatile fixed = free;                     /* nothing stores there */
USE(use_fixed, fixed)
static rel_t known = free;                              /* every store is seen */
void set_known(void) { known = note; }
USE(use_known, known)
