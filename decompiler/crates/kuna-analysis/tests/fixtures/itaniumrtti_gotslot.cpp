// Fixture for `itaniumrtti` on ARM32: a GOT slot holding a typeinfo address
// is no vtable. In PIC code `typeid(Tag)` loads Tag's typeinfo from the GOT,
// and the version script makes the typeinfo local, so its slot carries an
// R_ARM_RELATIVE relocation. The slot before it is the GLOB_DAT import slot of
// `ext_a`, which reads 0 like a vtable's offset-to-top, and the three after it
// hold a code address, the import slot of `ext_b` and another code address,
// like virtual slots. `Real` has a real vtable.
//
//   echo '{ global: _Z8ext_addrv; _Z8tag_infov; _Z7fn_addrv; _Z6b_addrv; _Z10other_addrv; _Z9make_realv; local: *; };' > gotslot.map
//   clang++-21 --target=armv7a-linux-gnueabihf -mfloat-abi=hard -fPIC -O2 -nostdinc++ \
//       -c -o itaniumrtti_gotslot_arm.o itaniumrtti_gotslot.cpp
//   ld.lld-21 -shared --version-script=gotslot.map -o itaniumrtti_gotslot_arm.so itaniumrtti_gotslot_arm.o
//   llvm-strip-21 --strip-all itaniumrtti_gotslot_arm.so
//
// (clang 21.1.8, lld 21.1.8, the Debian/Ubuntu clang-21 packages.) The GOT is
// then ext_a (0), Tag's typeinfo, local_fn, ext_b (0), other_fn and Real's
// vtable, in that order.

namespace std { class type_info; }

struct Tag {};
extern int ext_a;
extern int ext_b;
void local_fn();
void other_fn();

int *ext_addr() { return &ext_a; }
const std::type_info &tag_info() { return typeid(Tag); }
void (*fn_addr())() { return &local_fn; }
int *b_addr() { return &ext_b; }
void (*other_addr())() { return &other_fn; }

void local_fn() { ext_a = 1; }
void other_fn() { ext_a = 2; }

struct Real {
    virtual ~Real();
    virtual int get() const;
    int v = 3;
};
Real::~Real() {}
int Real::get() const { return v; }
Real *make_real() { return new Real; }
