namespace basic {
__attribute__((noinline)) int tick(int x) { return x * 3 + 1; }
}

extern "C" int start(int x) { return basic::tick(x) + 2; }
