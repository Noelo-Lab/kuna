/* Half of dwarfcrossunit_x86_64.so, with dwarfcrossunit_b.c. Link-time optimization keeps `int`,
 * `long` and `const char *` in this file's unit only; the other unit refers to them by their
 * .debug_info offset (DW_FORM_ref_addr). Build (in this directory; clang and ld.lld 21.1.8):
 *   clang --target=x86_64-linux-gnu --ld-path=<ld.lld> -O1 -g -flto -fPIC -ffreestanding \
 *     -fno-asynchronous-unwind-tables -shared -nostdlib -Wl,--build-id=none \
 *     "-ffile-prefix-map=$PWD=." -o dwarfcrossunit_x86_64.so dwarfcrossunit_a.c dwarfcrossunit_b.c */
#include "dwarfcrossunit.h"

struct item *first(struct list *list) { return list->items; }

int count(struct list *list) { return list->used; }
