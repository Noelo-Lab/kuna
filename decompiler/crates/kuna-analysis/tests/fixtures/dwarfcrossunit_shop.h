/* The types dwarfcrossunit_shop_a.cc and dwarfcrossunit_shop_b.cc share. */
namespace shop {
struct price {
    int whole;
    int cents;
};

struct item {
    struct tag {
        long code;
    };
    long key;
    price cost;
    tag label;
    int total(int count) const;
};
}  // namespace shop
