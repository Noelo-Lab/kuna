// An object with an array member: its first word is a vftable pointer, and the
// words behind it are indexed.
#define NI __attribute__((noinline))
typedef __SIZE_TYPE__ size_t;
volatile int sink;

struct Poly {
    size_t v[6];
    NI Poly() { v[0] = 0; }
    NI virtual size_t at(int i) { return v[i]; }
    NI virtual void touch() { v[0]++; }
    NI void set(int i, size_t k);
    NI size_t get(int i);
};
NI void Poly::set(int i, size_t k) { touch(); v[i] = k; }
NI size_t Poly::get(int i) { touch(); return v[i]; }

extern "C" int start() {
    Poly p;
    p.set(sink, 3);
    return (int)(p.get(sink) + p.at(1));
}
