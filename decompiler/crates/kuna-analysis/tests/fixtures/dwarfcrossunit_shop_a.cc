// Half of dwarfcrossunit_shop_lto_x86_64.so: see dwarfcrossunit_shop_b.cc.
#include "dwarfcrossunit_shop.h"

extern "C" long key_of(const shop::item *item) { return item->key; }

extern "C" shop::price *cost_of(shop::item *item) { return &item->cost; }
