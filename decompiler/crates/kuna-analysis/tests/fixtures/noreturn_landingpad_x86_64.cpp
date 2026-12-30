// An exception can resume a function at a landing pad, so a function whose
// normal path ends in a call that does not return still returns when a pad
// returns. Built without a C++ runtime: noreturn_landingpad_rt.c
// stubs the entry points the compiler calls. Rebuild (LLVM 22.1.2, LLD 21.1.8):
//   clang++ --target=x86_64-linux-gnu -O2 -fno-pic -fexceptions -fcf-protection=none \
//     -c noreturn_landingpad_x86_64.cpp -o lp.o
//   clang --target=x86_64-linux-gnu -O2 -fno-pic -fcf-protection=none \
//     -fno-asynchronous-unwind-tables -c noreturn_landingpad_rt.c -o rt.o
//   ld.lld -static -z max-page-size=0x1000 -Ttext=0x401000 --eh-frame-hdr -e _start \
//     lp.o rt.o -o noreturn_landingpad_x86_64
//
// caught: its pad follows `call raise_code` and returns 1, so it returns.
// caught_self: its pad follows `call __cxa_throw`, which no no-return walk
//   passes; the listing decodes it as the call's fall-through.
// caught_loop: its loop never ends, and its pad follows the loop's jump, so
//   no flow decodes the pad unless eh_frame_full is on.
// guarded and self_guarded: their pads run ~Guard and resume unwinding.
struct Guard {
    int *count;
    ~Guard();
};

extern "C" {
__attribute__((noinline)) void bump(int *count) { *count += 1; }

[[noreturn]] __attribute__((noinline)) void raise_code(int code) { throw code; }

__attribute__((noinline)) int caught(int code) {
    try {
        raise_code(code);
    } catch (...) {
        return 1;
    }
}

__attribute__((noinline)) int caught_self(int code) {
    try {
        throw code;
    } catch (...) {
        return 1;
    }
}

__attribute__((noinline)) void guarded(int *count, int code) {
    Guard guard{count};
    raise_code(code);
}

__attribute__((noinline)) void self_guarded(int *count, int code) {
    Guard guard{count};
    throw code;
}

__attribute__((noinline)) int use_caught(int code) { return caught(code) + 2; }

__attribute__((noinline)) int use_caught_self(int code) { return caught_self(code) + 3; }

__attribute__((noinline)) void maybe_raise(int code) {
    if (code > 9)
        throw code;
}

__attribute__((noinline)) int caught_loop(int code) {
    try {
        for (;;)
            maybe_raise(code);
    } catch (...) {
        return 1;
    }
}

__attribute__((noinline)) int use_caught_loop(int code) { return caught_loop(code) + 4; }
}

__attribute__((noinline)) Guard::~Guard() { bump(count); }
