/* wintypes fixture: an array of RECTs that GetWindowRect fills through a
 * pointer the loop advances, so no access names an element past the first.
 * Built for x86-64 with Ubuntu clang 14.0.0, llvm-dlltool 14 and lld-link
 * (the Rust toolchain's `rust-lld -flavor link`):
 *   llvm-dlltool -m i386:x86-64 -d user32_x86_64.def -l user32_x86_64.lib
 *   clang --target=x86_64-pc-windows-msvc -O2 -fno-builtin -c wintypes_rects.c -o rects.obj
 *   lld-link /entry:start /subsystem:console /nodefaultlib rects.obj user32_x86_64.lib /out:wintypes_rects_x86_64.exe
 * user32_x86_64.def is `LIBRARY user32.dll`, `EXPORTS`, `GetWindowRect`. */
typedef void *handle;
struct rect { int left, top, right, bottom; };
__declspec(dllimport) int __stdcall GetWindowRect(handle, struct rect *);

__declspec(noinline) int areas(handle *hw, int n)
{
    struct rect rcs[4];
    int i, sum = 0;
    for (i = 0; i < n && i < 4; i++)
        GetWindowRect(hw[i], &rcs[i]);
#pragma clang loop unroll(disable)
    for (i = 0; i < n && i < 4; i++)
        sum += (rcs[i].right - rcs[i].left) * (rcs[i].bottom - rcs[i].top);
    return sum;
}

int start(void)
{
    handle h[2] = {0, 0};
    return areas(h, 2);
}
