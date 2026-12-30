/* winconstants fixture: constants in the slots of Windows API calls that the
 * Windows metadata ties to a set of named values.
 * Built for i386 and x86-64 with Ubuntu clang 14.0.0, llvm-dlltool 14 and
 * lld-link (the Rust toolchain's `rust-lld -flavor link`), for each library L
 * of kernel32, user32, advapi32:
 *   llvm-dlltool -m i386 -k -d L_i386.def -l L_i386.lib
 *   llvm-dlltool -m i386:x86-64 -d L_x86_64.def -l L_x86_64.lib
 *   clang --target=i686-pc-windows-msvc -O2 -fno-builtin -c winconstants.c -o i386.obj
 *   lld-link /entry:start /subsystem:console /nodefaultlib /safeseh:no i386.obj *_i386.lib /out:winconstants_i386.exe
 *   clang --target=x86_64-pc-windows-msvc -O2 -fno-builtin -c winconstants.c -o x86_64.obj
 *   lld-link /entry:start /subsystem:console /nodefaultlib x86_64.obj *_x86_64.lib /out:winconstants_x86_64.exe
 * Each .def file lists its library's imports below (`LIBRARY L.dll`,
 * `EXPORTS`, one name per line; the i386 ones decorate each stdcall import
 * `@<bytes of arguments>`). No SDK header is needed: the declarations are
 * spelled out, under names of this file's own, and every constant is a
 * number. */
typedef unsigned int u32;
typedef __SIZE_TYPE__ uptr;
typedef void *handle;
#define STD __declspec(dllimport) __stdcall
#define NOINLINE __declspec(noinline)

struct region { void *base, *allocation; u32 protect;
#ifdef _WIN64
    unsigned short partition;
#endif
    uptr size; u32 state, now, type; };
struct wndclass {
    u32 size, style; void *proc; int clsextra, wndextra; handle instance, icon, cursor, brush;
    const char *menu, *name; handle small;
};

STD handle OpenProcess(u32, int, u32);
STD int CloseHandle(handle);
STD handle CreateMutexA(void *, int, const char *);
STD u32 GetLastError(void);
STD handle CreateFileA(const char *, u32, u32, void *, u32, u32, handle);
STD u32 GetFileSize(handle, u32 *);
STD uptr VirtualQuery(const void *, struct region *, uptr);
STD int lstrlenA(const char *);
STD void ExitProcess(u32);
STD int MessageBoxA(handle, const char *, const char *, u32);
STD unsigned short RegisterClassExA(const struct wndclass *);
STD int RegOpenKeyExA(handle, const char *, u32, u32, handle *);
STD int RegSetValueExA(handle, const char *, u32, u32, const void *, u32);
STD int RegCloseKey(handle);

/* Two flags of an access mask, and a BOOL. */
NOINLINE int peek(u32 pid)
{
    handle h = OpenProcess(0x400 | 0x10, 0, pid);
    if (!h)
        return 0;
    CloseHandle(h);
    return 1;
}

/* A style of two fields, one of no member's bits, and a result compared with
 * a name. */
NOINLINE int ask(const char *text)
{
    if (MessageBoxA(0, text, "?", 0x24) == 6)
        return 1;
    return MessageBoxA(0, text, "!", 7);
}

/* A result compared with an error code. */
NOINLINE int single(void)
{
    CreateMutexA(0, 1, "fixture");
    return GetLastError() == 0xb7;
}

/* A handle result compared with the invalid one, and the null one. */
NOINLINE u32 size_of(const char *path)
{
    u32 n;
    handle h = CreateFileA(path, 0x80000000, 1, 0, 3, 0x80, 0);
    if (h == (handle)-1 || !h)
        return 0;
    n = GetFileSize(h, 0);
    CloseHandle(h);
    return n;
}

/* Members of a record the call fills, compared with names. */
NOINLINE int committed(const void *p)
{
    struct region r;
    VirtualQuery(p, &r, sizeof r);
    return r.state == 0x1000 && r.now != 1;
}

/* A member stored. */
NOINLINE int window(handle inst)
{
    struct wndclass c = {0};
    c.size = sizeof c;
    c.style = 3;
    c.instance = inst;
    c.name = "fixture";
    return RegisterClassExA(&c);
}

/* A predefined key, an access right and a value type. */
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

void start(void)
{
    const char *path = "C:\\fixture.exe";
    u32 r = peek(4) + ask(path) + single() + size_of(path) + committed(path) + window(0) + autorun(path);
    ExitProcess(r);
}
