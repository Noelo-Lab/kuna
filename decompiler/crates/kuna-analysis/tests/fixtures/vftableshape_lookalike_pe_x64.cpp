// vftableshape fixture: constant function-pointer tables that a constructor or
// an initializer stores into an object as a vftable would be, next to real
// vftables. MSVC-ABI x64 C++ built /GR- (no RTTI), freestanding.
typedef decltype(sizeof(0)) size_t;

static char g_heap[4096];
static size_t g_top;

void *operator new(size_t n) {
    void *p = &g_heap[g_top];
    g_top += (n + 15) & ~(size_t)15;
    return p;
}
void operator delete(void *p) noexcept { (void)p; }
void operator delete(void *p, size_t n) noexcept { (void)p; (void)n; }

volatile int g_sink;
#define NOINLINE __declspec(noinline)

// Functions of integers: `Calc` points a member at a table of them.
typedef int (*binop)(int, int);
NOINLINE static int op_add(int a, int b) { return a + b + g_sink; }
NOINLINE static int op_sub(int a, int b) { return a - b + g_sink; }
NOINLINE static int op_mul(int a, int b) { return a * b + g_sink; }
static const binop calc_ops[] = {op_add, op_sub, op_mul};

// Handlers of a context struct whose first field is an int.
struct Ctx {
    int x, y;
};
typedef void (*handler)(Ctx *);
NOINLINE static void on_a(Ctx *c) { c->x += 1 + g_sink; }
NOINLINE static void on_b(Ctx *c) { c->y += 2 + g_sink; }
NOINLINE static void on_c(Ctx *c) { c->x ^= c->y; }
static const handler machine_steps[] = {on_a, on_b, on_c};
static const handler engine_steps[] = {on_c, on_b, on_a, on_b};

// A polymorphic class whose constructor also stores a pointer to a table of
// integer functions at +8.
struct Calc {
    const binop *ops;
    int acc;
    NOINLINE Calc();
    virtual ~Calc() {}
    virtual int run(int i, int a, int b);
};
NOINLINE Calc::Calc() : ops(calc_ops), acc(0) {}
int Calc::run(int i, int a, int b) { return acc += ops[i % 3](a, b); }

// Another, storing a pointer to a table of context handlers at +8.
struct Machine {
    const handler *steps;
    Ctx ctx;
    NOINLINE Machine();
    virtual ~Machine() {}
    virtual void step(int i);
};
NOINLINE Machine::Machine() : steps(machine_steps) { ctx.x = ctx.y = 0; }
void Machine::step(int i) { steps[i % 3](&ctx); }

// No virtual function: the handler table is the first member.
struct Engine {
    const handler *steps;
    Ctx ctx;
    NOINLINE Engine();
    NOINLINE void step(int i);
};
NOINLINE Engine::Engine() : steps(engine_steps) { ctx.x = 1; ctx.y = 2; }
NOINLINE void Engine::step(int i) { steps[i & 3](&ctx); }

// C: comparators of the data a sorter points at, stored at offset 0.
typedef int (*cmpfn)(const void *, const void *);
NOINLINE static int cmp_up(const void *a, const void *b) { return *(const int *)a - *(const int *)b; }
NOINLINE static int cmp_down(const void *a, const void *b) { return *(const int *)b - *(const int *)a; }
static const cmpfn sorter_cmps[] = {cmp_up, cmp_down};
struct Sorter {
    const cmpfn *cmps;
    int *data;
};
NOINLINE void sorter_init(Sorter *s, int *d) {
    s->cmps = sorter_cmps;
    s->data = d;
}

// Two bases: the secondary table at +8 holds adjustor thunks only.
struct IA {
    virtual int fa() = 0;
    virtual int ga() = 0;
};
struct IB {
    virtual int fb() = 0;
    virtual int gb() = 0;
};
struct AB : IA, IB {
    int v;
    NOINLINE AB(int x) : v(x) {}
    int fa() override { return v + 1; }
    int ga() override { return v + 2; }
    int fb() override { return v + 3; }
    int gb() override { return v + 4; }
};

NOINLINE int use_ib(IB *b) { return b->fb() + b->gb(); }

extern "C" int start() {
    Calc *c = new Calc;
    Machine *m = new Machine;
    Engine *e = new Engine;
    int d[2] = {3, 1};
    Sorter so;
    sorter_init(&so, d);
    m->step(g_sink);
    e->step(g_sink);
    AB *ab = new AB(7);
    int r = c->run(g_sink, 3, 4) + so.cmps[g_sink & 1](so.data, so.data + 1);
    r += use_ib(ab) + ab->fa() + ab->ga();
    delete c;
    delete m;
    return r;
}
