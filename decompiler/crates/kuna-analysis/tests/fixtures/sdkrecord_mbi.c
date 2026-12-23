/* sdkrecord fixture: a MEMORY_BASIC_INFORMATION cleared member by member
 * and handed to VirtualQuery twice, as the address to query and as the
 * record to fill.
 * Built for x86-64 with Ubuntu clang 14.0.0, llvm-dlltool 14 and lld-link
 * (the Rust toolchain's `rust-lld -flavor link`):
 *   llvm-dlltool -m i386:x86-64 -d kernel32_x86_64.def -l kernel32_x86_64.lib
 *   clang --target=x86_64-pc-windows-msvc -O0 -fno-builtin -c sdkrecord_mbi.c -o mbi.obj
 *   lld-link /entry:start /subsystem:console /nodefaultlib mbi.obj kernel32_x86_64.lib /out:sdkrecord_mbi_x86_64.exe
 * kernel32_x86_64.def is `LIBRARY kernel32.dll`, `EXPORTS`, `VirtualQuery`.
 * The declarations are spelled out under names of this file's own, so no SDK
 * header is needed. */
typedef unsigned int u32;
typedef unsigned short u16;
typedef __SIZE_TYPE__ uptr;
#define STD __declspec(dllimport) __stdcall
#define NOINLINE __declspec(noinline)

struct region {
    void *base, *allocation_base; u32 allocation_protect;
#ifdef _WIN64
    u16 partition;
#endif
    uptr size; u32 state, protect, type;
};

STD uptr VirtualQuery(const void *, struct region *, uptr);

/* The allocation that holds the stack, read from the record VirtualQuery
 * fills about the record's own address. */
NOINLINE int stack_base(void **out)
{
    struct region r;
    r.base = 0;
    r.allocation_base = 0;
    r.allocation_protect = 0;
#ifdef _WIN64
    r.partition = 0;
#endif
    r.size = 0;
    r.state = 0;
    r.protect = 0;
    r.type = 0;
    if (VirtualQuery(&r, &r, sizeof r) != sizeof r)
        return 0;
    *out = r.allocation_base;
    return 1;
}

int start(void)
{
    void *p;
    return stack_base(&p);
}
