/* procaddress_declined fixture: GetProcAddress results whose pointer is not
 * the named API's declaration, though the name is a literal.
 * Built for i386 with Ubuntu clang 14.0.0, llvm-dlltool 14 and lld-link (the
 * Rust toolchain's `rust-lld -flavor link`):
 *   llvm-dlltool -m i386 -k -d kernel32_i386.def -l kernel32_i386.lib
 *   clang --target=i686-pc-windows-msvc -O2 -fno-builtin -c procaddress_declined.c -o declined.obj
 *   lld-link /entry:start /subsystem:console /nodefaultlib /safeseh:no declined.obj kernel32_i386.lib /out:procaddress_declined_i386.exe
 * kernel32_i386.def is the one procaddress.c describes. No SDK header is
 * needed: the declarations are spelled out under names of this file's own. */
typedef unsigned int u32;
typedef void *handle;
typedef int (__stdcall *farproc)(void);
#define STD __declspec(dllimport) __stdcall
#define NOINLINE __declspec(noinline)

STD handle LoadLibraryA(const char *);
STD handle GetModuleHandleA(const char *);
STD farproc GetProcAddress(handle, const char *);

typedef void (__stdcall *sleep_fn)(u32);
typedef u32 (__stdcall *tick_fn)(void);
typedef int (__stdcall *pair_fn)(int, int);

/* A writable name the program rewrites before it asks: Sleep, not GetTickCount. */
char name[16] = "GetTickCount";
NOINLINE u32 rewritten(handle k, u32 ms)
{
    static const char sleep[] = "Sleep";
    int i;
    for (i = 0; i < 6; i++)
        ((volatile char *)name)[i] = sleep[i];
    ((sleep_fn)GetProcAddress(k, name))(ms);
    return ms + 1;
}

/* A program's own library, whose path has spaces, exporting its own MessageBoxA. */
NOINLINE int spaced(int a)
{
    handle h = LoadLibraryA("C:\\Program Files\\Some App\\plugin.dll");
    return ((pair_fn)GetProcAddress(h, "MessageBoxA"))(a, 3);
}

/* Past the API's first instruction. */
NOINLINE u32 skipped(handle k, u32 ms)
{
    ((sleep_fn)((char *)GetProcAddress(k, "Sleep") + 5))(ms);
    return ms + 2;
}

/* One function returns either of two names' results. */
NOINLINE farproc either(handle k, int which)
{
    if (which) {
        farproc p = GetProcAddress(k, "Sleep");
        __asm__ volatile("nop");
        return p;
    }
    return GetProcAddress(k, "GetTickCount");
}

/* Two names' results in one table, read at a computed index. */
volatile int slot = 1;
__attribute__((optnone)) NOINLINE u32 table(handle k)
{
    farproc t[2];
    t[0] = GetProcAddress(k, "Sleep");
    t[1] = GetProcAddress(k, "GetTickCount");
    return ((tick_fn)t[slot])();
}

u32 total;
void start(void)
{
    handle k = GetModuleHandleA("kernel32.dll");
    total = rewritten(k, 1) + spaced(2) + skipped(k, 3) + ((tick_fn)either(k, 0))() + table(k);
}
