// Functions in a table that run on an object which does not hold that table.
#define NI __attribute__((noinline))
typedef __SIZE_TYPE__ size_t;
volatile int sink;
volatile size_t size;
alignas(16) char heap[512];
int used;
void *operator new(size_t n) noexcept { void *p = heap + used; used += (n + 15) & ~15; return p; }
void operator delete(void *, size_t) noexcept { sink++; }

// A class behind a table of callbacks that take it as void *.
struct Stream {
    int n;
    NI Stream(int k) : n(k) {}
    NI virtual ~Stream() { sink += n; }
    NI virtual int read(int k) { return n + k; }
    NI virtual int write(int k) { n = k; return n * 3; }
};
struct SinkOps { int (*push)(void *, int); int (*flush)(void *); void (*done)(void *); };
NI static int s_push(void *c, int n) { Stream *s = (Stream *)c; int r = s->write(n); return r + s->read(n + 1); }
NI static int s_flush(void *c) { return ((Stream *)c)->read(9) + 1; }
NI static void s_done(void *c) { ((Stream *)c)->n = 0; }
static const SinkOps stream_ops = {s_push, s_flush, s_done};
struct Sink {
    const SinkOps *ops;
    void *ctx;
    NI Sink(Stream *s) : ops(&stream_ops), ctx(s) {}
};
NI int sink_use(Sink *s, int k) { int r = s->ops->push(s->ctx, k); r += s->ops->flush(s->ctx); s->ops->done(s->ctx); return r; }

// A context whose first member points at plain data.
struct Cfg { const char *name; size_t limit; const char *path; size_t used; };
struct Conn { Cfg *cfg; size_t n; };
struct ConnOps { size_t (*avail)(void *); const char *(*title)(void *); size_t (*left)(void *, size_t); void (*reset)(void *); };
NI static size_t c_avail(void *c) { return ((Conn *)c)->cfg->limit; }
NI static const char *c_title(void *c) { Conn *k = (Conn *)c; return k->n ? k->cfg->name : k->cfg->path; }
NI static size_t c_left(void *c, size_t n) { Conn *k = (Conn *)c; k->n += n; return k->cfg->limit - k->cfg->used - n; }
NI static void c_reset(void *c) { ((Conn *)c)->n = 0; }
static const ConnOps conn_ops = {c_avail, c_title, c_left, c_reset};
struct Port { const ConnOps *ops; void *ctx; int st; };
NI void port_init(Port *p, Conn *c) { p->ops = &conn_ops; p->ctx = c; p->st = 1; }
NI size_t port_use(Port *p, size_t k) {
    size_t r = p->ops->avail(p->ctx);
    sink = *p->ops->title(p->ctx);
    r += p->ops->left(p->ctx, k);
    p->ops->reset(p->ctx);
    return r;
}

// A C object with its interface first and a table of helpers after it.
struct Filter;
struct FilterVtbl { int (*addref)(Filter *); int (*release)(Filter *); int (*state)(Filter *, int); };
struct FilterOps { int (*start)(Filter *, int); int (*stop)(Filter *); void (*destroy)(Filter *); };
struct Filter { const FilterVtbl *vtbl; int ref; const FilterOps *ops; int st; };
NI static int f_addref(Filter *f) { return ++f->ref; }
NI static int f_release(Filter *f) { int r = --f->ref; if (!r) f->ops->destroy(f); return r; }
NI static int f_state(Filter *f, int k) { f->st = k; return k ? f->ops->start(f, k) : f->ops->stop(f); }
static const FilterVtbl filter_vtbl = {f_addref, f_release, f_state};
NI static int r_start(Filter *f, int k) { f->st = k; return f->vtbl->addref(f) + k; }
NI static int r_stop(Filter *f) { return f->vtbl->release(f) + 1; }
NI static void r_destroy(Filter *f) { f->st = -1; f->ref = 0; }
static const FilterOps rend_ops = {r_start, r_stop, r_destroy};
NI void rend_init(Filter *f) { f->vtbl = &filter_vtbl; f->ref = 1; f->ops = &rend_ops; f->st = 0; }

// A variable that is the table on one path and the object on the other.
void *volatile kept;
NI int either_word(Stream *s, int k) {
    void *p = k > 3 ? *(void **)s : (void *)s;
    kept = p;
    return s->read(k) + 1;
}

extern "C" int start() {
    Stream *s = new Stream(sink);
    Sink k(s);
    int r = sink_use(&k, sink);
    r += either_word(s, sink);
    delete s;
    Cfg cfg = {"a", size, "b", size};
    Conn c = {&cfg, 0};
    Port p;
    port_init(&p, &c);
    r += (int)port_use(&p, size);
    Filter f;
    rend_init(&f);
    r += f.vtbl->state(&f, sink) + f.vtbl->state(&f, 0);
    return r;
}
