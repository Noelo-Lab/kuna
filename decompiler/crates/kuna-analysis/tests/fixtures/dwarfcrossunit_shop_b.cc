// Three libraries, built in this directory with clang and ld.lld 21.1.8 by
//   clang --target=x86_64-linux-gnu --ld-path=<ld.lld> -O1 -fPIC -ffreestanding \
//     -fno-asynchronous-unwind-tables -shared -nostdlib -Wl,--build-id=none "-ffile-prefix-map=$PWD=."
// followed by:
//   -g -flto -o dwarfcrossunit_shop_lto_x86_64.so dwarfcrossunit_shop_a.cc dwarfcrossunit_shop_b.cc
//     (the types are in the other file's unit, named by DW_FORM_ref_addr)
//   -gdwarf-4 -fdebug-types-section -o dwarfcrossunit_shop_types4_x86_64.so dwarfcrossunit_shop_b.cc
//     (each struct has a unit of its own in .debug_types, named by DW_FORM_ref_sig8)
//   -gdwarf-5 -fdebug-types-section -o dwarfcrossunit_shop_types5_x86_64.so dwarfcrossunit_shop_b.cc
//     (as with DWARF 4, but in .debug_info)
#include "dwarfcrossunit_shop.h"

extern "C" long code_of(const shop::item *item) { return item->label.code; }

extern "C" long code_at(const shop::item::tag *tag) { return tag->code; }

extern "C" shop::price price_of(const shop::item *item) { return item->cost; }

extern "C" int whole_of(const shop::item *item) { return item->cost.whole; }
