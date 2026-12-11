namespace ns {
int counter = 3;
struct Foo { static int sval; int f(); };
int Foo::sval = 5;
int Foo::f() { return sval + counter; }
}
namespace { int hidden = 7; }
__attribute__((noinline)) int seed(int x) { return x * 3 + hidden++; }
int get_static(int x) { static int guarded = seed(x); return guarded + ns::counter; }
int pick(int x) {
    if (x) { static int n = 1; return n += x; }
    static int n = 2; return n *= 3;
}
int main(int c, char **) { ns::Foo foo; return get_static(c) + pick(c) + foo.f(); }
