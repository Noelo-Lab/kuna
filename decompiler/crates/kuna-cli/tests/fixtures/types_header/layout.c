#include "layout.h"
_Static_assert(__builtin_offsetof(struct Item, value) == 16 && sizeof(struct Item) == 32, "Item");
_Static_assert(__builtin_offsetof(struct Wire, len) == 1 && sizeof(struct Wire) == 5, "Wire");
unsigned item_value(struct Item *p) { return p->value; }
unsigned wire_len(struct Wire *w) { return w->len; }
