// A constructor fills an array member in a loop, built without optimization.
// The base constructor stores only the vftable pointer. The arrays behind it are
// of structures: a plain one, and one with a vftable pointer.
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

struct Rec { void *tag; size_t last; };
NI void init(Rec *r) { r->tag = r; r->last = 3; }
NI void carry(Rec *r, int i, size_t k) { r[i].last = k + r->last; }
NI size_t both(Rec *r, int i) { init(r); carry(r, i, 4); return (size_t)r->tag + r->last; }
static Rec recs[3];

struct Cell {
    size_t x;
    NI Cell() { x = 1; }
    NI virtual int value() { return (int)x; }
    NI virtual void set(int k) { x = k; }
};
NI void reset(Cell *c) { c->x = 9; c->set(3); }
NI int fill(Cell *c, int n) {
    reset(c);
    int r = c->value();
    for (int i = 1; i < n; i++) { c[i].x = r; r += c[i].value(); }
    return r;
}

// The same with the element's address computed again for the call.
typedef int (*Value)(Cell *);
NI int again(Cell *c, int n) {
    reset(c);
    int r = (int)c->x;
    for (int i = 1; i < n; i++) { c[i].x = r; Value v = **(Value **)&c[i]; r += v(&c[i]); }
    return r;
}

extern "C" int start() {
    Filled f;
    Poly p;
    Cell c[3];
    Poly *q = sink ? &f : &p;
    q->touch();
    return (int)q->at(sink) + (int)both(recs, sink) + fill(c, sink) + again(c, sink);
}
