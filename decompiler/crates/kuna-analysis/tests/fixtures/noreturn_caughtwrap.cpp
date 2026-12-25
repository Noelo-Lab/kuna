// The endless loop a caller catches an exception from, behind two wrappers, the
// inner of which can also exit; through a pointer; through the GOT of a MIPS and
// an AArch64 library; and on 32-bit x86 PE, whose handlers are registered once
// for the whole function. The three parts are separate objects, or
// the compiler sees the loop is endless and drops the return paths around it.
// Read, never run. Rebuild (clang and lld 21.1.8):
//   C="clang++-21 -O1 -fno-pic -fcf-protection=none --target=x86_64-linux-gnu"
//   for p in 1 2 3; do $C -DPART=$p -c noreturn_caughtwrap.cpp -o $p.o; done
//   ld.lld-21 -static -z max-page-size=0x1000 --eh-frame-hdr -e entry 1.o 2.o 3.o -o noreturn_caughtwrap_x86_64
//   for each of mipsel and aarch64 as ARCH:
//     C="clang++-21 -O1 -fPIC -fno-plt --target=ARCH-linux-gnu"
//     for p in 1 2 3; do $C -DPART=$p -c noreturn_caughtwrap.cpp -o $p.o; done
//     ld.lld-21 -shared -z max-page-size=0x1000 --eh-frame-hdr 1.o 2.o 3.o -o noreturn_caughtwrap_ARCH.so
//   for each of x86_64:x64 and i686:x86 as ARCH:MACHINE:
//     C="clang-cl-21 --target=ARCH-pc-windows-msvc /c /O1 /Oy- /GS- /EHs /w"
//     for p in 1 2 3; do $C /DPART=$p noreturn_caughtwrap.cpp /Fo$p.obj; done
//     lld-link-21 /nologo /nodefaultlib /subsystem:console /debug:symtab /safeseh:no /Brepro \
//       /entry:entry /machine:MACHINE /out:noreturn_caughtwrap_MACHINE.exe 1.obj 2.obj 3.obj
//
// loop, cycle: `for (;;) step(...)`, step throws. quits: `if (bad(...)) exit(2);`,
// then calls cycle. outer: calls quits. run catches what outer lets through and
// returns seen + 7; run_loop calls loop itself and returns seen + 8. run_seh and
// run_seh_loop (PE) are the same with `__except`, and return seen + 9 and seen + 10.
// run_ptr calls the loop held through a pointer and returns seen + 12.
// keyed (x86-64 ELF): a loop whose way out is a Linux static key, a NOP that
// __jump_table names and that is patched to a jump; run_key returns seen + 11.
#ifdef _WIN32
#define NI extern "C" __declspec(noinline)
#else
#define NI extern "C" __attribute__((noinline))
#endif
#if !defined(_WIN32) && defined(__x86_64__)
#define KEYED
#endif
extern "C" volatile int seen;
NI int step(int);
NI int bad(int);
NI void exit(int);
NI void loop(int);
NI void cycle(int);
NI void quits(int);
NI void outer(int);
NI void keyed(int);
NI void held(int);

#if PART == 1
volatile int seen;
NI void exit(int code) { for (;;) seen = code; }
NI int bad(int code) { return seen == code + 77; }
NI int step(int code) {
    if (code > 9)
        throw code;
    return code + seen;
}
NI void loop(int code) {
    for (;;)
        code = step(code);
}
NI void cycle(int code) {
    for (;;)
        code = step(code + 1);
}
NI void held(int code) {
    for (;;)
        code = step(code + 2);
}
#ifdef KEYED
NI void keyed(int code) {
    for (;;) {
        seen = code++;
        asm goto("1: .byte 0x0f, 0x1f, 0x44, 0x00, 0x00\n"
                 ".pushsection __jump_table, \"a\"\n"
                 ".long 1b - ., %l[out] - .\n .quad 0\n"
                 ".popsection" : : : : out);
    }
out:
    return;
}
#endif

// The runtime's entry points, as stubs.
#ifdef _WIN32
extern "C" int _fltused = 0;
extern "C" void *const type_info_vtable[2] asm("??_7type_info@@6B@") = {0, 0};
extern "C" int _except_handler3(void *, void *, void *, void *) { return seen + 1; }
extern "C" int __C_specific_handler(void *, void *, void *, void *) { return seen + 2; }
extern "C" int __CxxFrameHandler3(void *, void *, void *, void *) { return seen + 3; }
extern "C" void __stdcall _CxxThrowException(void *, void *) { for (;;) seen = 4; }
#else
extern "C" {
static char slot[64];
const void *_ZTIi[2];
void *__cxa_allocate_exception(unsigned long) { return slot; }
void __cxa_throw(void *, void *, void (*)(void *)) { for (;;) seen = 4; }
void *__cxa_begin_catch(void *object) { return object; }
void _Unwind_Resume(void *) { for (;;) seen = 6; }
void __cxa_end_catch() { seen = 5; }
int __gxx_personality_v0() { return seen; }
}
#endif
#elif PART == 2
NI void quits(int code) {
    if (bad(code))
        exit(2);
    cycle(code);
    seen = 6;
}
NI void outer(int code) {
    seen = code;
    quits(code + 1);
    seen = 7;
}
#else
NI int run(int code) {
    try {
        outer(code);
    } catch (int) {
    }
    return seen + 7;
}
NI int run_loop(int code) {
    try {
        loop(code);
    } catch (int) {
    }
    return seen + 8;
}
NI int run_ptr(int code) {
    void (*volatile callee)(int) = held;
    try {
        callee(code);
    } catch (int) {
    }
    return seen + 12;
}
#ifdef KEYED
NI int run_key(int code) {
    keyed(code);
    return seen + 11;
}
#endif
#ifdef _WIN32
NI int run_seh(int code) {
    __try {
        outer(code);
    } __except (1) {
    }
    return seen + 9;
}
NI int run_seh_loop(int code) {
    __try {
        loop(code);
    } __except (1) {
    }
    return seen + 10;
}
#endif
extern "C" int entry() {
    int sum = run(1) + run_loop(2) + run_ptr(6);
#ifdef _WIN32
    sum += run_seh(3) + run_seh_loop(4);
#endif
#ifdef KEYED
    sum += run_key(5);
#endif
    return sum;
}
#endif
