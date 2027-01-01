// A constructor that clears a block behind the last member stored one by one.
typedef unsigned long long size_t;
#define NI __attribute__((noinline))
volatile int sink;
char pool[256];

struct Part {
    long long a, b;
    NI void init() { a = sink; b = 2; }
    NI void link(void *to) { b = (long long)to; }
};
struct Packet {
    virtual int seal(int k) { return (int)(last += k); }
    virtual int open(int k) { return last == k; }
    char name[24];
    Part part;
    long long last;
    short kind;
    char tag;
    long long body[4];
    NI Packet() {
        part.init();
        tag = 0;
        kind = 0;
        last = 0;
        for (long long &w : body) w = 0;
        part.link(0);
        part.link(name);
    }
};
void *operator new(size_t, void *p) { return p; }

extern "C" __attribute__((used)) int start() {
    Packet *volatile p = new (pool) Packet;
    return p->seal(3) + p->open(4);
}
