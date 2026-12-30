// An exception is the way out of an endless loop, and a caller that catches it
// goes on. The compiler gives the catch block and the loop's return one address,
// so a caller that ends at the call loses the code after its try block.
// The two halves are separate objects, or the compiler sees the loop is endless
// and drops the caller's return path. Read, never run. Rebuild (clang 14.0.0,
// GNU ld 2.38):
//   F="-O2 -fno-pic -fexceptions -fcf-protection=none --target=x86_64-linux-gnu"
//   clang++ $F -DLOOPS -c noreturn_caughtloop_x86_64.cpp -o loops.o
//   clang++ $F -c noreturn_caughtloop_x86_64.cpp -o callers.o
//   clang $F -fno-asynchronous-unwind-tables -c noreturn_landingpad_rt.c -o rt.o
//   ld -static -z max-page-size=0x1000 -Ttext=0x401000 --eh-frame-hdr -e _start \
//     loops.o callers.o rt.o -o noreturn_caughtloop_x86_64
//
// pump: `for (;;) step(...)`, step throws. run catches and returns seen + 7.
// drain: the same behind a frame whose cleanup pad resumes the unwind.
//   run_drain catches and returns seen + 8.
// spin: an endless loop with nothing to catch: idle, its caller, ends at the call.
extern "C" {
extern volatile int seen;
void step(int);
void pump(int);
void drain(int);
void spin(int);
int run(int);
int run_drain(int);
void idle(int);
}

struct Guard {
    ~Guard();
};

#ifdef LOOPS
volatile int seen;
Guard::~Guard() { seen = 0; }

extern "C" {
__attribute__((noinline)) void step(int code) {
    if (code > 9)
        throw code;
    seen = code;
}
void pump(int code) {
    for (;;)
        step(code++);
}
void drain(int code) {
    Guard guard;
    for (;;)
        step(code++);
}
void spin(int code) {
    for (;;)
        seen = code++;
}
}
#else
extern "C" {
__attribute__((noinline)) int run(int code) {
    try {
        pump(code);
    } catch (...) {
    }
    return seen + 7;
}
__attribute__((noinline)) int run_drain(int code) {
    try {
        drain(code);
    } catch (...) {
    }
    return seen + 8;
}
__attribute__((noinline)) void idle(int code) {
    spin(code + 1);
    seen = 9;
}

int use_caught(int code) { return run(code) + run_drain(code); }
int use_caught_self(int code) { idle(code); return 0; }
void guarded(int *, int) {}
void self_guarded(int *, int) {}
}
#endif
