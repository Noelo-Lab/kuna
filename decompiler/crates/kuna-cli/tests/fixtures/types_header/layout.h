/* Records whose layout the alignment and packing decorations set. */
struct Item { unsigned char tag; _Alignas(16) unsigned int value; };
struct Wire { unsigned char kind; unsigned int len; } __attribute__((packed));
unsigned item_value(struct Item *p);
unsigned wire_len(struct Wire *w);
