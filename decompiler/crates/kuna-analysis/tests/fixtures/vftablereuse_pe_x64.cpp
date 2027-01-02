// Objects whose vftable changes where the code around them does not show it,
// for `vftableshape`. See README.md for the build.
typedef decltype(sizeof(0)) size_t;
#define NI __declspec(noinline)
static unsigned char heap_[1 << 12];
static size_t top_;
NI void *operator new(size_t n) { void *p = heap_ + top_; top_ += (n + 15) & ~(size_t)15; return p; }
inline void *operator new(size_t, void *p) noexcept { return p; }
volatile int sink;
NI int ext1(int k) { return sink * k; }
NI int ext2(int k) { return sink - k; }

struct Shape {
    int s;
    NI Shape(int k) : s(k) {}
    NI virtual int area() { return s; }
    NI virtual int grow(int d) { s += d; return s; }
};
struct Square : Shape { NI Square(int k) : Shape(k) {} NI int area() override { return s * s; } };
struct Circle : Shape { int r; NI Circle(int k) : Shape(k + 1), r(k) {} NI int area() override { return s * 3 + r; } };
// A branch comes before the constructor's table store.
struct Poly : Shape { int n; NI Poly(int k) : Shape(k > 4 ? ext1(k) : ext2(k)), n(k) {} NI int area() override { return s + n; } };
NI void touch(Shape *p) { sink += p->s; }

// Two objects in one stack slot.
NI int scopes(int k) {
    int r = 0;
    { Square a(k); touch(&a); r += __builtin_launder((Shape *)&a)->area(); }
    { Circle b(k); touch(&b); r += __builtin_launder((Shape *)&b)->area(); }
    return r;
}
NI int scopes_poly(int k) {
    int r = 0;
    { Square a(k); touch(&a); r += __builtin_launder((Shape *)&a)->area(); }
    { Poly b(k); touch(&b); r += __builtin_launder((Shape *)&b)->area(); }
    return r;
}

// The base's constructor is inlined with an if/else, so the derived table's
// store comes after a branch.
struct Node {
    int v, w;
    __forceinline Node(int k) { v = ext1(k); if (k > 3) w = ext2(k); else w = ext1(k + 1); }
    NI virtual int eval() { return v; }
    NI virtual int cost(int a) { return w * a; }
};
struct Add : Node { int r; NI Add(int k) : Node(k) { r = k; } NI int eval() override { return v + r; } };
NI void plain_node(Node *n, int k) { new (n) Node(k); }
NI int use_add(int k) { Node *n = new Add(k); return n->cost(k) + n->eval(); }

// The base's constructor is inlined with a locked increment between the two
// table stores.
long live_;
struct Counted {
    long refs;
    __forceinline Counted() : refs(1) { __atomic_fetch_add(&live_, 1, 5); }
    NI virtual int kind() { return (int)refs; }
    NI virtual int weigh(int a) { return (int)refs + a; }
};
struct File : Counted { int fd; NI File(int k) : fd(k) {} NI int kind() override { return fd; } };
NI void plain_counted(Counted *c) { new (c) Counted; }
NI int use_file(int k) { Counted *c = new File(k); return c->kind() * c->weigh(k); }

// A method one table holds rebuilds the object it runs on.
struct State { int n; NI State(int k) : n(k) {} NI virtual int run(int k); NI virtual int name() { return 1; } };
struct Done : State { NI Done(int k) : State(k) {} NI int run(int k) override { return n - k; } NI int name() override { return 2; } };
NI void become_done(State *s, int k) { int keep = s->n; if (k > 100) keep = 0; new (s) Done(keep); }
NI int State::run(int k) { int r = name(); if (k > 3) become_done(this, k); return r + __builtin_launder(this)->name(); }

extern "C" int start() {
    Node *raw = (Node *)operator new(32);
    plain_node(raw, 2);
    State *s = new State(4);
    Counted *c = (Counted *)operator new(32);
    plain_counted(c);
    return use_file(sink) + c->kind() + scopes(sink) + scopes_poly(sink) + use_add(sink) + raw->eval() + s->run(7) + s->name();
}
