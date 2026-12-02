/* A tag declared before its definition, which also declares a variable. */
struct Item;
struct Item { unsigned tag; unsigned value; } item_template;
unsigned item_value(struct Item *p);
