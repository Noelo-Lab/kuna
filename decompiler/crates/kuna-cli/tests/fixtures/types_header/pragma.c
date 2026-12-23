#include "pragma.h"
_Static_assert(__builtin_offsetof(struct Hdr, port) == 5 && sizeof(struct Hdr) == 7, "Hdr");
_Static_assert(__builtin_offsetof(struct Pair, b) == 2 && sizeof(struct Pair) == 6, "Pair");
_Static_assert(__builtin_offsetof(struct Msg, data) == 4 && sizeof(struct Msg) == 4, "Msg");
unsigned hdr_port(struct Hdr *h) { return h->port; }
unsigned pair_b(struct Pair *p) { return p->b; }
char msg_byte(struct Msg *m, long i) { return m->data[i]; }
