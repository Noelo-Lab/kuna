int counter = 9;
namespace ns {
int counter = 3;
int restrict = 1;
int _Bool = 2;
__attribute__((noinline)) int h(int a) { return a + ::counter + ns::counter; }
__attribute__((noinline)) int k(int a) { restrict += a; return restrict + _Bool; }
}
template<class T> struct Box { virtual T open() { return b; } T b; };
__attribute__((noinline)) int open_box(Box<int> *b) { return b->open(); }
struct f { int n(); int k; };
int f::n() { return k * 2; }
__attribute__((noinline)) int f(int a) { static int n = a; return n++; }
int main(int c, char **) {
    Box<int> b; b.b = c;
    struct f s; s.k = c;
    return ns::h(c) + ns::k(c) + open_box(&b) + f(c) + s.n();
}
