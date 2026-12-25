/* The types dwarfcrossunit_a.c and dwarfcrossunit_b.c share. */
struct item {
    long key;
    const char *text;
};

struct list {
    struct item *items;
    int used;
    int room;
};
