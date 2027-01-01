// A constructor fills an array member in a loop, built without optimization.
// The base constructor stores only the vftable pointer.
#define NI __attribute__((noinline))
typedef __SIZE_TYPE__ size_t;
volatile int sink;

struct Poly {
    size_t v[6];
    NI virtual size_t at(int i) { return v[i]; }
    NI virtual void touch() { v[0]++; }
};
struct Filled : Poly {
    NI Filled() { for (int i = 0; i < 6; i++) v[i] = i; }
    NI size_t at(int i) override { return v[i] + 1; }
};

extern "C" int start() {
    Filled f;
    Poly p;
    Poly *q = sink ? &f : &p;
    q->touch();
    return (int)q->at(sink);
}
