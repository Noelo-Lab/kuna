typedef struct Inner { unsigned low:2, flag:1, high:29; } Inner;
typedef struct Outer { unsigned flag; Inner inner; } Outer;
unsigned nested_wide(Outer *p) {
    unsigned long word;
    __builtin_memcpy(&word, p, sizeof word);
    return (word >> 34) & 1;
}
void change_wide(Outer *p, unsigned long value) {
    unsigned long word;
    __builtin_memcpy(&word, p, sizeof word);
    word = (word & ~(1UL << 34)) | ((value & 1) << 34);
    __builtin_memcpy(p, &word, sizeof word);
}
unsigned nested_value_wide(Outer p) {
    unsigned long word;
    __builtin_memcpy(&word, &p, sizeof word);
    return (word >> 34) & 1;
}

typedef struct First { Inner inner; unsigned flag; } First;
unsigned first_read(First *p) { return p->inner.flag; }
void first_write(First *p, unsigned n) { p->inner.flag = n; }
unsigned indexed_read(First *p, int i) { return p[i].inner.flag; }

typedef struct Wrap { Inner w; } Wrap;
typedef struct Returned { unsigned first; Wrap inner; } Returned;
__attribute__((noinline)) Returned snapshot(Returned *p) { return *p; }
unsigned returned_read(Returned *p) { return snapshot(p).inner.w.flag; }
unsigned wrapped_value(Returned p) { return p.inner.w.flag; }
__attribute__((noinline)) Wrap small_snapshot(Wrap *p) { return *p; }
unsigned small_return(Wrap *p) { return small_snapshot(p).w.flag; }

volatile unsigned observations;
__attribute__((noinline)) Inner observe(Inner *p) {
    observations++;
    return *p;
}
extern void consume(Inner);
unsigned saved_return(Inner *p) {
    Inner saved = observe(p);
    consume(saved);
    return saved.flag;
}

unsigned shared_pointer(Returned *p) { return p->inner.w.flag + p->inner.w.low; }
unsigned saved_fields(Returned *p, unsigned n) {
    unsigned before = p->inner.w.flag + p->inner.w.low;
    p->inner.w.flag = n;
    return before;
}

long narrowed(Returned *p) { return (short)snapshot(p).first; }
__attribute__((noinline)) void consume_wrap(Wrap value) { observations += value.w.high; }
unsigned saved_wrapper(Wrap *p, unsigned n) {
    Wrap saved = small_snapshot(p);
    p->w.flag = n;
    consume_wrap(saved);
    return saved.w.flag;
}

typedef struct Holder { unsigned long pad[17]; Inner options; unsigned tail; } Holder;
typedef struct Parent { int kind; Holder holder; } Parent;
__attribute__((optimize("O2"))) void set_options(Parent *p, unsigned a, unsigned c) {
    p->holder.options.low = a;
    p->holder.options.high = c;
}
