namespace basic {
__attribute__((noinline)) int tick(int x) { return x * 3 + 1; }
namespace {
__attribute__((noinline)) int helper(int a) { return a * 5; }
}
}

extern "C" int start(int x) { return basic::tick(x) + basic::helper(x) + 2; }
