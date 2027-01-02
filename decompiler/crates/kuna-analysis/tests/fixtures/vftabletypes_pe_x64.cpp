// Virtual calls whose object the program ties to one vftable, to several, or to
// none, for `vftableshape`. See README.md for the build.
typedef decltype(sizeof(0)) size_t;
#define NI __declspec(noinline)
static unsigned char heap_[1 << 12];
static size_t top_;
NI void *operator new(size_t n) { void *p = heap_ + top_; top_ += (n + 15) & ~(size_t)15; return p; }
inline void *operator new(size_t, void *p) noexcept { return p; }
volatile int sink;

struct Widget {
    int x, y;
    NI Widget(int a, int b) : x(a), y(b) {}
    NI virtual int width() { return x; }
    NI virtual int measure(int pad) { return width() * 3 + pad; }   // in every table
    NI virtual void draw(int a, int b) { sink += a * b + x; }
};
struct Button : Widget {
    int label;
    NI Button(int l) : Widget(3, 4), label(l) {}
    NI int width() override { return label + 2; }
    NI virtual int press(int force, const char *who) { draw(force, label); return width() * force + who[0]; }
};
struct Leaf : Widget {
    int k;
    NI Leaf(int a) : Widget(a, a), k(a) {}
    NI int width() override { return k ^ 5; }
    NI void draw(int a, int b) override { sink += measure(a) - b; }
};
struct Listener { int lid; virtual void on_event(int code, int arg) = 0; virtual int weight() { return lid; } };
struct Panel : Widget, Listener {
    int cnt;
    NI Panel(int c) : Widget(c, c + 1), cnt(c) { lid = c; }
    NI void on_event(int code, int arg) override { cnt += code * arg + weight(); }
};

// A C structure of callbacks: it dispatches the way an object does.
struct FileOps { int (*open)(void *f, int mode); int (*close)(void *f); };
struct File { const FileOps *ops; int fd; };
NI static int disk_open(void *f, int mode) { ((File *)f)->fd = mode; return 1; }
NI static int disk_close(void *f) { ((File *)f)->fd = -1; return 0; }
static const FileOps disk_ops = {disk_open, disk_close};
NI void file_init(File *f) { f->ops = &disk_ops; f->fd = 0; }
NI int file_use(File *f) { return f->ops->open(f, 2) + f->ops->close(f); }

NI int use_widget(Widget *w, int p) { w->draw(p, 1); return w->measure(p); }
NI void fire(Listener *l, int c) { l->on_event(c, 5); }
NI int made_here(int k) { Button *b = new Button(k); int r = b->press(k, "x"); use_widget(b, 1); b->draw(k, 2); return r; }
NI int on_stack(int k) { Panel p(k); fire(&p, 1); Widget *w = &p; use_widget(w, k); return w->measure(3); }
NI int either(int k) { Widget *w = k & 1 ? (Widget *)new Button(k) : new Leaf(k); use_widget(w, 2); return w->measure(k) + 1; }
NI int rebuilt(Leaf *l, int k) { Widget *o = l; o->draw(1, k); Widget *w = new (l) Widget(k, k); use_widget(w, 0); return w->measure(1) + 1; }

extern "C" int start() {
    Panel *p = new Panel(4);
    fire(p, 2);
    int t = made_here(3) + on_stack(5) + either(sink) + rebuilt(new Leaf(4), 3) + use_widget(p, 6);
    File f;
    file_init(&f);
    return t + file_use(&f) + sink;
}
