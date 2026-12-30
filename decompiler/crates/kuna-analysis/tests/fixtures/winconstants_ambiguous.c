/* winconstants_ambiguous fixture: values the Windows metadata's sets name
 * twice, or name with a member that belongs elsewhere, so that no name is
 * right in every call.
 * Built for i386 with Ubuntu clang 14.0.0, llvm-dlltool 14 and lld-link (the
 * Rust toolchain's `rust-lld -flavor link`), for each library L of kernel32
 * and user32:
 *   llvm-dlltool -m i386 -k -d L_i386.def -l L_i386.lib
 *   clang --target=i686-pc-windows-msvc -O2 -fno-builtin -c winconstants_ambiguous.c -o i386.obj
 *   lld-link /entry:start /subsystem:console /nodefaultlib /safeseh:no i386.obj *_i386.lib /out:winconstants_ambiguous_i386.exe
 * Each .def file lists its library's imports below (`LIBRARY L.dll`,
 * `EXPORTS`, one stdcall name per line decorated `@<bytes of arguments>`).
 * No SDK header is needed: the declarations are spelled out, and every
 * constant is a number. */
typedef unsigned int u32;
typedef void *handle;
struct rect { int left, top, right, bottom; };
#define STD __declspec(dllimport) __stdcall
#define NOINLINE __declspec(noinline)

STD handle CreateWindowExA(u32, const char *, const char *, u32, int, int, int, int, handle, handle, handle, void *);
STD int DrawFrameControl(handle, struct rect *, u32, u32);
STD int AppendMenuA(handle, u32, unsigned long, const char *);
STD int SetConsoleMode(handle, u32);
STD int MessageBoxA(handle, const char *, const char *, u32);
STD void ExitProcess(u32);

/* A push button: bit 0 is BS_DEFPUSHBUTTON, the class's own; the
 * metadata's window styles name it WS_ACTIVECAPTION. */
NOINLINE handle button(handle parent, handle inst)
{
    return CreateWindowExA(0, "BUTTON", "OK", 0x50000001, 0, 0, 80, 20, parent, (handle)1, inst, 0);
}

/* A top-level window: 0x20000 is WS_MINIMIZEBOX here and WS_GROUP in a
 * dialog's control. The second style is WS_OVERLAPPEDWINDOW | WS_VISIBLE. */
NOINLINE handle frame(handle inst)
{
    handle h = CreateWindowExA(0, "fixture", "a", 0xca0000, 0, 0, 200, 100, 0, 0, inst, 0);
    if (h)
        return h;
    return CreateWindowExA(0x80, "fixture", "b", 0x10cf0000, 0, 0, 200, 100, 0, 0, inst, 0);
}

/* The state of a button: 0x10 is DFCS_BUTTONPUSH and 0 DFCS_BUTTONCHECK,
 * which are DFCS_SCROLLSIZEGRIPRIGHT and DFCS_CAPTIONCLOSE for a scroll bar
 * and a caption. */
NOINLINE int draw(handle dc, struct rect *r)
{
    DrawFrameControl(dc, r, 4, 0x10);
    return DrawFrameControl(dc, r, 4, 0);
}

/* MF_DEFAULT, which is also ChangeMenu's MF_REMOVE; an icon of MB_ICONHAND,
 * which MB_ICONERROR is defined as. */
NOINLINE int menu(handle m)
{
    AppendMenuA(m, 0x1000, 1, "x");
    return MessageBoxA(0, "x", "y", 0x10);
}

/* An output handle's ENABLE_PROCESSED_OUTPUT, which is also
 * ENABLE_PROCESSED_INPUT. */
NOINLINE int console(handle out)
{
    return SetConsoleMode(out, 1);
}

void start(void)
{
    struct rect r = {0, 0, 10, 10};
    handle h = frame(0);
    u32 n = (u32)(unsigned long)button(h, 0) + draw(0, &r) + menu(0) + console(0);
    ExitProcess(n);
}
