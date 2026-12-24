// vftableshape fixture: MSVC-ABI x64 C++ built /GR- (no RTTI), freestanding.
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
extern "C" int _purecall() { return 0; }

struct Shape {
    int id;
    explicit Shape(int i);
    virtual ~Shape();
    virtual int area() const = 0;
    virtual int perimeter() const;
};

struct Circle : Shape {
    int r;
    explicit Circle(int r);
    ~Circle() override;
    int area() const override;
};

struct Square : Shape {
    int s;
    explicit Square(int s);
    int area() const override;
    int perimeter() const override;
};

// Red and Blue compile to the same code: /OPT:ICF folds their methods and then
// their vftables into one table.
struct Red : Shape {
    int v;
    explicit Red(int v);
    int area() const override;
};
struct Blue : Shape {
    int v;
    explicit Blue(int v);
    int area() const override;
};

struct Drawable {
    virtual void draw(int x) = 0;
};
struct Named {
    virtual int name_len() const = 0;
};
struct Widget : Shape, Drawable, Named {
    int w;
    explicit Widget(int w);
    int area() const override;
    void draw(int x) override;
    int name_len() const override;
};

int g_sink;

// A table of functions of integers whose address is stored through a
// pointer parameter, as a constructor stores a vftable: not a vftable.
typedef int (*binop)(int, int);
static int op_and(int a, int b) { return a & b; }
static int op_or(int a, int b) { return a | b; }
static int op_shl(int a, int b) { return a << (b & 7); }
static const binop driver_ops[] = {op_and, op_or, op_shl};
struct Driver { const binop *ops; int n; };
__declspec(noinline) void driver_init(Driver *d) { d->ops = driver_ops; d->n = 3; }
__declspec(noinline) int driver_run(Driver *d, int a) {
    int r = a;
    for (int i = 0; i < d->n; i++)
        r = d->ops[i](r, i + 1);
    return r;
}

__declspec(noinline) Shape::Shape(int i) : id(i) {}
__declspec(noinline) Shape::~Shape() { g_sink += id; }
__declspec(noinline) int Shape::perimeter() const { return id * 4; }

__declspec(noinline) Circle::Circle(int r_) : Shape(1), r(r_) {}
__declspec(noinline) Circle::~Circle() { g_sink -= r; }
__declspec(noinline) int Circle::area() const { return 3 * r * r; }

__declspec(noinline) Square::Square(int s_) : Shape(2), s(s_) {}
__declspec(noinline) int Square::area() const { return s * s; }
__declspec(noinline) int Square::perimeter() const { return 4 * s; }

__declspec(noinline) Red::Red(int v_) : Shape(3), v(v_) {}
__declspec(noinline) int Red::area() const { return v * 7 + id; }
__declspec(noinline) Blue::Blue(int v_) : Shape(3), v(v_) {}
__declspec(noinline) int Blue::area() const { return v * 7 + id; }

__declspec(noinline) Widget::Widget(int w_) : Shape(5), w(w_) {}
__declspec(noinline) int Widget::area() const { return w + id; }
__declspec(noinline) void Widget::draw(int x) { g_sink += x * w; }
__declspec(noinline) int Widget::name_len() const { return 6 + w; }

__declspec(noinline) Shape *make(int k, int x) {
    switch (k) {
    case 0: return new Circle(x);
    case 1: return new Square(x);
    case 2: return new Red(x);
    case 3: return new Blue(x);
    default: return new Widget(x);
    }
}

__declspec(noinline) int total_area(Shape **v, int n) {
    int s = 0;
    for (int i = 0; i < n; i++)
        s += v[i]->area();
    return s;
}

__declspec(noinline) int perim_of(Shape *s) { return s->perimeter(); }
__declspec(noinline) void draw_at(Drawable *d, int x) { d->draw(x); }
__declspec(noinline) int name_of(Named *n) { return n->name_len(); }
__declspec(noinline) void destroy(Shape *s) { delete s; }

extern "C" int start() {
    Shape *v[5];
    for (int i = 0; i < 5; i++)
        v[i] = make(i, i + 2);
    int t = total_area(v, 5) + perim_of(v[1]);
    Widget *w = static_cast<Widget *>(v[4]);
    draw_at(w, 3);
    t += name_of(w);
    for (int i = 0; i < 5; i++)
        destroy(v[i]);
    Driver d;
    driver_init(&d);
    t += driver_run(&d, 5);
    return t + g_sink;
}
