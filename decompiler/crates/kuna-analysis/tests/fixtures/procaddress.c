/* procaddress fixture: pointers that GetProcAddress returns for an API, and
 * the calls made through them.
 * Built for i386 and x86-64 with Ubuntu clang 14.0.0, llvm-dlltool 14 and
 * lld-link (the Rust toolchain's `rust-lld -flavor link`):
 *   llvm-dlltool -m i386 -k -d kernel32_i386.def -l kernel32_i386.lib
 *   llvm-dlltool -m i386:x86-64 -d kernel32_x86_64.def -l kernel32_x86_64.lib
 *   clang --target=i686-pc-windows-msvc -O2 -fno-builtin -c procaddress.c -o i386.obj
 *   lld-link /entry:start /subsystem:console /nodefaultlib /safeseh:no i386.obj kernel32_i386.lib /out:procaddress_i386.exe
 *   clang --target=x86_64-pc-windows-msvc -O2 -fno-builtin -c procaddress.c -o x86_64.obj
 *   lld-link /entry:start /subsystem:console /nodefaultlib x86_64.obj kernel32_x86_64.lib /out:procaddress_x86_64.exe
 * The .def files hold `LIBRARY kernel32.dll`, `EXPORTS` and LoadLibraryA,
 * GetModuleHandleA and GetProcAddress, one per line (decorated
 * `@<bytes of arguments>` for i386). No SDK header is needed: the
 * declarations are spelled out under names of this file's own. */
typedef unsigned int u32;
typedef __SIZE_TYPE__ uptr;
typedef void *handle;
typedef int (__stdcall *farproc)(void);
#define STD __declspec(dllimport) __stdcall
#define NOINLINE __declspec(noinline)

STD handle LoadLibraryA(const char *);
STD handle GetModuleHandleA(const char *);
STD farproc GetProcAddress(handle, const char *);

struct entry { u32 size, usage, pid; uptr heap; u32 module, threads, parent; int base; u32 flags; char file[260]; };
typedef handle (__stdcall *snapshot_fn)(u32, u32);
typedef int (__stdcall *first_fn)(handle, struct entry *);
typedef int (__stdcall *list_fn)(u32 *, u32, u32 *);
typedef u32 (__stdcall *tick_fn)(void);
typedef int (__stdcall *length_fn)(const void *);

/* Two kernel32 exports, called through the pointers kept for them. */
NOINLINE u32 first_process(void)
{
    handle k = LoadLibraryA("kernel32.dll");
    snapshot_fn snap = (snapshot_fn)GetProcAddress(k, "CreateToolhelp32Snapshot");
    first_fn first = (first_fn)GetProcAddress(k, "Process32First");
    struct entry e;
    handle h;
    if (!snap || !first)
        return 0;
    h = snap(2, 0);
    e.size = sizeof e;
    return first(h, &e) ? e.pid : 0;
}

/* psapi exports EnumProcesses. */
NOINLINE u32 count_processes(u32 *ids)
{
    list_fn list = (list_fn)GetProcAddress(LoadLibraryA("PSAPI.DLL"), "EnumProcesses");
    u32 got = 0;
    if (!list || !list(ids, 4096, &got))
        return 0;
    return got / 4;
}

/* A module handle of the caller's. */
NOINLINE u32 uptime(handle k)
{
    tick_fn ticks = (tick_fn)GetProcAddress(k, "GetTickCount");
    return ticks ? ticks() : 0;
}

/* One pointer holds the result for two names. */
NOINLINE int either(handle k, const void *s)
{
    length_fn length = (length_fn)GetProcAddress(k, "lstrlenA");
    if (!length)
        length = (length_fn)GetProcAddress(k, "lstrlenW");
    return length(s);
}

/* user32 does not export GetTickCount, plugin.dll is no system library, and
 * GetModuleHandleA(0) is this program. */
NOINLINE u32 elsewhere(void)
{
    tick_fn a = (tick_fn)GetProcAddress(LoadLibraryA("user32.dll"), "GetTickCount");
    tick_fn b = (tick_fn)GetProcAddress(LoadLibraryA("plugin.dll"), "GetTickCount");
    tick_fn c = (tick_fn)GetProcAddress(GetModuleHandleA(0), "GetTickCount");
    return a() + b() + c();
}

/* An ordinal, and a name the caller passes. */
NOINLINE u32 by_number(handle k, const char *name)
{
    tick_fn a = (tick_fn)GetProcAddress(k, (const char *)7);
    tick_fn b = (tick_fn)GetProcAddress(k, name);
    return a() + b();
}

/* A global, which other functions read. */
tick_fn kept;
NOINLINE u32 keep(handle k)
{
    kept = (tick_fn)GetProcAddress(k, "GetTickCount");
    return kept();
}

u32 ids[1024], total;
void start(void)
{
    handle k = GetModuleHandleA("kernel32.dll");
    total = first_process() + count_processes(ids) + uptime(k) + either(k, "x") + elsewhere()
        + by_number(k, "GetTickCount") + keep(k);
}
