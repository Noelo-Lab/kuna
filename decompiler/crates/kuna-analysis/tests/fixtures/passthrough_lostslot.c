/* Three hooks that a setter writes through an address the walk of the setter loses, and one
 * whose address it only compares and masks to a small number.
 *
 *   <arch>-linux-musl-gcc -O2 -fno-pic -no-pie -static -nostdlib -ffreestanding -fno-section-anchors
 *     -Wl,--build-id=none passthrough_lostslot.c -o passthrough_lostslot_<arch>        (aarch64, x86_64)
 */
#define NOINLINE __attribute__((noinline))
#define ADDRESS(p, hook) void **p = (void **)&hook; __asm__ volatile("" : "+r"(p))

typedef int (*hook_t)(int, int);
NOINLINE int one(int a, int b) { return a * b + 1; }
NOINLINE int two(int a) { return a + 2; }
static hook_t hook_sel = one, hook_other = one, hook_far = one, hook_mask = one, hook_kept = one;
static void **volatile seen;

/* A select picks the address (csel, cmov). */
NOINLINE void set_sel(int c, void *f) { *(void **)(c ? &hook_sel : &hook_other) = f; }

/* The walk stops after 8,000 instructions, with the address in a register. */
NOINLINE void set_far(void *f) {
  ADDRESS(p, hook_far);
  __asm__ volatile(".rept 8100\n nop\n .endr");
  *p = f;
}

/* A mask that keeps an address. */
NOINLINE void set_mask(int c, void *f) {
  ADDRESS(p, hook_mask);
  *(void **)(((unsigned long)p + (c & 7)) & -8ul) = f;
}

/* The address stays in a register that no callee gets. */
#ifdef __aarch64__
#define SCRATCH "x9"
#else
#define SCRATCH "r11"
#endif
NOINLINE int look(void) {
  register void **p __asm__(SCRATCH) = (void **)&hook_kept;
  __asm__ volatile("" : "+r"(p));
  return two(p == seen ? 1 : (int)((unsigned long)p & 0xff));
}

NOINLINE int call_sel(int a, int b) { return hook_sel(a, b); }
NOINLINE int call_other(int a, int b) { return hook_other(a, b); }
NOINLINE int call_far(int a, int b) { return hook_far(a, b); }
NOINLINE int call_mask(int a, int b) { return hook_mask(a, b); }
NOINLINE int call_kept(int a, int b) { return hook_kept(a, b); }

void _start(int k) {
  hook_kept = one;
  set_sel(k, two);
  set_far(two);
  set_mask(k, two);
  volatile int s = look() + call_sel(k, 1) + call_other(k, 2) + call_far(k, 3) + call_mask(k, 4) + call_kept(k, 5);
  for (;;) s++;
}
