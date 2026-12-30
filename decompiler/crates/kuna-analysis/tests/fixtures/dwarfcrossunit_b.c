/* The other half of dwarfcrossunit_x86_64.so: see dwarfcrossunit_a.c. */
#include "dwarfcrossunit.h"

int room(struct list *list) { return list->room - list->used; }

struct item *last(struct list *list) { return &list->items[list->used - 1]; }

void forget(struct list *list) { list->used = 0; }
