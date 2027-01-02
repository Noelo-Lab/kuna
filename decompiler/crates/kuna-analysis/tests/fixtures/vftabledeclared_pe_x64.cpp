// A C interface with debug info, whose methods have names, beside a C++ class.
struct Stream;
struct StreamVtbl {
    int (*Read)(Stream *, void *, unsigned);
    int (*Write)(Stream *, const void *, unsigned);
    void (*Release)(Stream *);
};
struct Stream {
    const StreamVtbl *lpVtbl;
};

struct Lock;
struct LockVtbl {
    int (*Enter)(Lock *);
    int (*Leave)(Lock *);
    void (*Drop)(Lock *);
};
struct Lock {
    const LockVtbl *lpVtbl;
};

struct Medium {
    int kind;
    union {
        Stream *stream;
        Lock *lock;
        void *handle;
    } u;
};

extern "C" {
__declspec(dllexport) volatile int sink;

__attribute__((noinline)) void get_medium(Medium *m, void *from) {
    m->kind = sink;
    m->u.handle = from;
}

// The object is in a union on the stack.
__declspec(dllexport) int copy_out(void *from, char *to) {
    Medium m;
    get_medium(&m, from);
    int n = m.u.stream->lpVtbl->Read(m.u.stream, to, 16);
    m.u.stream->lpVtbl->Release(m.u.stream);
    return n;
}

// The object is in a union in memory.
__declspec(dllexport) int put_in(Medium *m, const char *from) {
    return m->u.stream->lpVtbl->Write(m->u.stream, from, 16) + 1;
}

// Nothing declares what this object is.
__declspec(dllexport) int poke(void *object) {
    return (*(int (***)(void *))object)[1](object) + 1;
}
}

// Its table is longer than the interface's.
struct Shape {
    int sides;
    __attribute__((noinline)) Shape(int n) : sides(n) {}
    virtual int area() { return sides; }
    virtual int edge() { return sides + 1; }
    virtual void grow(int by) { sides += by; }
    virtual void shrink(int by) { sides -= by; }
    virtual int twice() { return sides * 2; }
};

extern "C" __attribute__((used)) int start() {
    Shape s(4);
    Shape *volatile p = &s;
    p->grow(2);
    char b[16];
    return p->area() + p->edge() + sink;
}
