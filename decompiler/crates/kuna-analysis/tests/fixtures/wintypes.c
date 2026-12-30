/* wintypes fixture: Windows API calls through the import table whose
 * parameters, results and structures the SDK names.
 * Built for i386 and x86-64 with Ubuntu clang 14.0.0, llvm-dlltool 14 and
 * lld-link (the Rust toolchain's `rust-lld -flavor link`), for each library L
 * of kernel32, user32, advapi32, psapi:
 *   llvm-dlltool -m i386 -k -d L_i386.def -l L_i386.lib
 *   llvm-dlltool -m i386:x86-64 -d L_x86_64.def -l L_x86_64.lib
 *   clang --target=i686-pc-windows-msvc -O2 -fno-builtin -c wintypes.c -o i386.obj
 *   lld-link /entry:start /subsystem:console /nodefaultlib /safeseh:no i386.obj *_i386.lib /out:wintypes_i386.exe
 *   clang --target=x86_64-pc-windows-msvc -O2 -fno-builtin -c wintypes.c -o x86_64.obj
 *   lld-link /entry:start /subsystem:console /nodefaultlib x86_64.obj *_x86_64.lib /out:wintypes_x86_64.exe
 * Each .def file lists its library's imports below (`LIBRARY L.dll`,
 * `EXPORTS`, one name per line; the i386 ones decorate each stdcall import
 * `@<bytes of arguments>`). No SDK header is needed: the declarations are
 * spelled out, under names of this file's own. */
typedef unsigned int u32;
typedef unsigned short u16;
typedef unsigned char u8;
typedef __SIZE_TYPE__ uptr;
typedef void *handle;
#define STD __declspec(dllimport) __stdcall
#define NOINLINE __declspec(noinline)

struct version { u32 size, major, minor, build, platform; char csd[128]; };
struct startup {
    u32 cb; char *reserved, *desktop, *title; u32 x, y, cx, cy, xc, yc, fill, flags;
    u16 show, cb2; u8 *data; handle in, out, err;
};
struct process { handle process, thread; u32 pid, tid; };
struct wndclass {
    u32 size, style; void *proc; int clsextra, wndextra; handle instance, icon, cursor, brush;
    const char *menu, *name; handle small;
};
struct point { int x, y; };
struct msg { handle window; u32 message; uptr wparam, lparam; u32 time; struct point at; };
struct time { u32 low, high; };
struct coord { short x, y; };
struct screen { struct coord size, cursor; u16 attributes; short window[4]; struct coord most; };
union large { struct { u32 low; int high; } part; long long whole; };
struct exception { u32 code, flags; struct exception *next; void *at; u32 count; uptr info[15]; };
#ifdef _WIN64
struct __declspec(align(16)) context { uptr head[19], sp, regs[11], pc; u8 rest[0x3d0]; };
#else
struct context { u32 head[46], pc, cs, flags, sp; u8 rest[0x204]; };
#endif
struct pointers { struct exception *record; struct context *context; };

STD int GetVersionExA(struct version *);
STD int CreateProcessA(const char *, char *, void *, void *, int, u32, void *, const char *, struct startup *, struct process *);
STD u32 WaitForSingleObject(handle, u32);
STD int CloseHandle(handle);
STD u32 GetTickCount(void);
STD handle OpenProcess(u32, int, u32);
STD int TerminateProcess(handle, u32);
STD void GetSystemTimeAsFileTime(struct time *);
STD int QueryPerformanceCounter(union large *);
STD int GetConsoleScreenBufferInfo(handle, struct screen *);
STD int SetConsoleCursorPosition(handle, struct coord);
STD int lstrlenA(const char *);
STD void ExitProcess(u32);
STD void RtlCaptureContext(struct context *);
STD int UnhandledExceptionFilter(struct pointers *);
STD int EnumProcesses(u32 *, u32, u32 *);
__declspec(dllimport) int __cdecl wsprintfA(char *, const char *, ...);
STD u16 RegisterClassExA(const struct wndclass *);
STD handle LoadCursorA(handle, const char *);
STD int GetMessageA(struct msg *, handle, u32, u32);
STD int TranslateMessage(const struct msg *);
STD uptr DispatchMessageA(const struct msg *);
STD uptr DefWindowProcA(handle, u32, uptr, uptr);
STD int RegOpenKeyExA(handle, const char *, u32, u32, handle *);
STD int RegSetValueExA(handle, const char *, u32, u32, const void *, u32);
STD int RegCloseKey(handle);

/* A record the API fills: two members are tested. */
NOINLINE int is_nt(void)
{
    struct version v;
    v.size = sizeof v;
    GetVersionExA(&v);
    return v.platform == 2 && v.major > 4;
}

/* An array of a scalar typedef, and one value of it. */
NOINLINE u32 total(void)
{
    u32 ids[256], needed, i, sum = 0;
    if (!EnumProcesses(ids, sizeof ids, &needed))
        return 0;
    for (i = 0; i < needed / sizeof(u32); i++)
        sum += ids[i];
    return sum;
}

/* A handle held across calls. */
NOINLINE int stop(u32 pid)
{
    handle h = OpenProcess(1, 0, pid);
    int ok;
    if (!h)
        return 0;
    ok = TerminateProcess(h, 0);
    CloseHandle(h);
    return ok;
}

/* A record cleared member by member, one the call fills, and a cdecl
 * variadic import among stdcall ones. */
NOINLINE int launch(const char *path)
{
    struct startup s = {0};
    struct process p;
    char line[260];
    s.cb = sizeof s;
    s.flags = 1;
    wsprintfA(line, "\"%s\" /q %d", path, GetTickCount());
    if (!CreateProcessA(0, line, 0, 0, 0, 0, 0, 0, &s, &p))
        return 0;
    WaitForSingleObject(p.process, 0xffffffff);
    CloseHandle(p.thread);
    CloseHandle(p.process);
    return 1;
}

uptr __stdcall proc(handle w, u32 m, uptr wp, uptr lp)
{
    return m == 2 ? 0 : DefWindowProcA(w, m, wp, lp);
}

/* A callback member, and a record handed to three calls in a loop. */
NOINLINE int window(handle inst)
{
    struct wndclass c = {0};
    struct msg m;
    c.size = sizeof c;
    c.proc = proc;
    c.instance = inst;
    c.cursor = LoadCursorA(0, (const char *)32512);
    c.name = "fixture";
    if (!RegisterClassExA(&c))
        return 1;
    while (GetMessageA(&m, 0, 0, 0) > 0) {
        TranslateMessage(&m);
        DispatchMessageA(&m);
    }
    return (int)m.wparam;
}

/* A 64-bit record read as one number, and one read by its halves on i386. */
NOINLINE u32 seed(void)
{
    struct time t;
    union large c;
    GetSystemTimeAsFileTime(&t);
    QueryPerformanceCounter(&c);
#ifdef _WIN64
    return (u32)((*(unsigned long long *)&t ^ (unsigned long long)c.whole) >> 7);
#else
    return t.low ^ t.high ^ c.part.low ^ (u32)c.part.high;
#endif
}

/* A key opened and written. */
NOINLINE int autorun(const char *path)
{
    handle k;
    int r = RegOpenKeyExA((handle)(uptr)(int)0x80000001, "Software\\x", 0, 2, &k);
    if (r)
        return r;
    r = RegSetValueExA(k, "x", 0, 1, path, lstrlenA(path) + 1);
    RegCloseKey(k);
    return r;
}

/* A four-byte record passed by value. */
NOINLINE int home(handle console)
{
    struct screen s;
    struct coord c;
    GetConsoleScreenBufferInfo(console, &s);
    c.x = 0;
    c.y = s.cursor.y;
    return SetConsoleCursorPosition(console, c);
}

NOINLINE void clear(u8 *p, u32 n)
{
    while (n--)
        *p++ = 0;
}

/* Two records reached only through the members of a third that hold their
 * addresses, one with an address in an integer member. */
NOINLINE int report(u32 code, void *at)
{
    struct context c;
    struct exception e;
    struct pointers p;
    RtlCaptureContext(&c);
    c.pc = (uptr)at;
    c.sp = (uptr)__builtin_frame_address(0);
    clear((u8 *)&e, sizeof e);
    e.code = code;
    e.flags = 1;
    e.at = at;
    p.record = &e;
    p.context = &c;
    return UnhandledExceptionFilter(&p);
}

void start(void)
{
    u32 n = is_nt() + total() + seed();
    n += stop(n) + launch("a.exe") + window((handle)0) + autorun("b.exe") + home((handle)7);
    n += report(n, (void *)start);
    ExitProcess(n);
}
