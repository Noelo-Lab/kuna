/* Jumps through a table whose index the code bounds, where some entries inside the bound have no word in
 * the file. ro_import's second word is filled by a relocation of an import, and writable's by a caller of
 * set_writable; hole has a null between two functions. The other tables end inside their bound, or fill it:
 * full has a function for every index, tail only nulls after its functions, and labels is a
 * switch on 3 bits whose table has 6 rows, with the words of past behind it. Built by clang 22.1.2 and LLD 21.1.8 with
 *   clang --target=x86_64-linux-gnu -O2 -fPIC -shared -nostdlib -fuse-ld=lld -fcf-protection=none \
 *     -fno-asynchronous-unwind-tables -Wl,--build-id=none -Wl,-z,max-page-size=4096 \
 *     -o partial_table_x86_64.so partial_table_x86_64.c
 */
#define LOCAL __attribute__((noinline, visibility("hidden")))
typedef void (*release_t)(void *);
extern void free(void *);
long kept;
LOCAL void keep(void *p) { kept = (long)p; }
LOCAL void other(void *p) { kept = (long)p + 1; }

static const release_t ro_import[2] = { keep, free };
static release_t writable[2] = { keep };
static const release_t hole[4] = { keep, 0, other };
static const release_t full[2] = { keep, other };
static const release_t tail[4] = { keep, other };

void set_writable(release_t f) { writable[1] = f; }
void by_import(void *p, unsigned w) { ro_import[w & 1](p); }
void by_import_guard(void *p, unsigned w) { if (w < 2) ro_import[w](p); }
void by_writable(void *p, unsigned w) { writable[w & 1](p); }
void by_hole(void *p, unsigned w) { hole[w & 3](p); }
void by_full(void *p, unsigned w) { full[w & 1](p); }
void by_tail(void *p, unsigned w) { tail[w & 3](p); }

const int past[2] = { 0x40000000, 0x40000000 };
void labels(unsigned w) {
    switch (w & 7) {
    case 0: keep((void *)10); break;
    case 1: other((void *)21); break;
    case 2: kept += 32; break;
    case 3: kept *= 43; break;
    case 4: kept ^= 54; break;
    case 5: kept = 65; break;
    default: __builtin_unreachable();
    }
}
