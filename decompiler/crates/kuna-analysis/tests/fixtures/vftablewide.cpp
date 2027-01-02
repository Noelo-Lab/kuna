// A constructor clears two members with one store and then sets the first.
// The three classes differ past their vftable pointer.
#define NI __attribute__((noinline))
typedef __SIZE_TYPE__ size_t;
volatile int sink;
#if __SIZEOF_POINTER__ == 8
typedef long long Two __attribute__((vector_size(16), aligned(1), may_alias));
#define CLEAR(x) (*(volatile Two *)&x = (Two){0, 0})
#else
typedef double Two __attribute__((aligned(1), may_alias));
#define CLEAR(x) (*(volatile Two *)&x = 0)
extern "C" int _fltused = 0;
#endif

struct Base {
    size_t first, second;
    NI virtual size_t sum() { return first + second; }
    NI virtual void set(size_t k) { first = k; }
};
struct Sized : Base {
    NI Sized(size_t k) { CLEAR(first); first = k; }
    NI size_t sum() override { return first; }
};
struct Named : Base {
    NI Named() { CLEAR(first); first = (size_t) "name"; }
    NI size_t sum() override { return second + 1; }
};
// Only cleared: nothing is stored to a member by itself.
struct Blank : Base {
    NI Blank() { CLEAR(first); }
    NI size_t sum() override { return second + 2; }
};
NI size_t use(Base *b) { b->set(3); return b->sum() + 1; }

extern "C" __attribute__((used)) int start() {
    Sized a(sink);
    Named b;
    Blank c;
    return (int)(use(&a) + use(&b) + use(&c));
}
