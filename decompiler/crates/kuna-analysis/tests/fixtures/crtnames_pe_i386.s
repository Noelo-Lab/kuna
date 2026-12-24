# kuna fixture: a `/GS` function with a frame over a page, and the two
# statically linked C runtime helpers MSVC calls from one, with no symbols.
#   work    (0x401000): `int Work(const char *s)`: char buf[0x2000];
#                       `Fill(buf, s, 0x2000)` (fill.dll) then `return buf[0]`.
#                       The prologue calls _chkstk and stores the cookie, the
#                       epilogue calls __security_check_cookie.
#   _chkstk (0x401050): the stack probe of the VS2005-2022 x86 runtime.
#   __security_check_cookie (0x401080): `cmp ecx,[cookie]; jne +2; rep ret;
#                       jmp __report_gsfailure`, on the SecurityCookie the load
#                       configuration names.
#   __report_gsfailure (0x401090): stores the failing value and terminates.
#   watch   (0x4010b0): the check's instructions on another global; its jump
#                       goes to changed (0x4010c0). Not the checker.
#   user    (0x4010d0): calls watch.
#   scratch (0x4010e0): `Scratch(const char *s, unsigned n)`: calls the probe for
#                       `_alloca(n + 8)` through the jump at 0x401110, as a debug
#                       build's incremental link does, then Fill(buf, s, n).
#                       start is 0x401120.
#
# Build (Ubuntu clang 21.1.8, llvm-dlltool 21, LLD 21.1.8; /Brepro makes it
# byte-reproducible):
#   llvm-dlltool -m i386 -d fill.def -l fill.lib
#   llvm-dlltool -m i386 -k -d kernel32.def -l kernel32.lib
#   clang --target=i686-pc-windows-msvc -c crtnames_pe_i386.s -o c.obj
#   lld-link /nologo /entry:start /subsystem:console /nodefaultlib /base:0x400000 \
#     /fixed /safeseh:no /opt:noref /Brepro /out:crtnames_pe_i386.exe c.obj \
#     fill.lib kernel32.lib
# The .def files are `LIBRARY <dll>`, `EXPORTS`, then one name per line:
#   fill.dll: Fill; kernel32.dll: GetCurrentProcess@0, TerminateProcess@8.
# Where the assembler would pick another encoding than MSVC, the instruction is
# spelled as bytes.
    .intel_syntax noprefix
    .text
_work:
    push ebp
    .byte 0x8b, 0xec                    # mov ebp, esp
    mov eax, 0x2004
    call __chkstk
    mov eax, dword ptr [___security_cookie]
    xor eax, ebp
    mov dword ptr [ebp - 4], eax
    push 0x2000
    push dword ptr [ebp + 8]
    lea eax, [ebp - 0x2004]
    push eax
    call dword ptr [__imp__Fill]
    add esp, 12
    movsx eax, byte ptr [ebp - 0x2004]
    mov ecx, dword ptr [ebp - 4]
    xor ecx, ebp
    call ___security_check_cookie
    mov esp, ebp
    pop ebp
    ret

    .p2align 4, 0xcc
__chkstk:
    push ecx
    lea ecx, [esp + 4]
    .byte 0x2b, 0xc8                    # sub ecx, eax
    .byte 0x1b, 0xc0                    # sbb eax, eax
    not eax
    .byte 0x23, 0xc8                    # and ecx, eax
    .byte 0x8b, 0xc4                    # mov eax, esp
    and eax, 0xfffff000
1:
    .byte 0x3b, 0xc8                    # cmp ecx, eax
    jb 2f
    .byte 0x8b, 0xc1                    # mov eax, ecx
    pop ecx
    xchg esp, eax
    mov eax, dword ptr [eax]
    mov dword ptr [esp], eax
    ret
2:
    sub eax, 0x1000
    test dword ptr [eax], eax
    jmp 1b

    .p2align 4, 0xcc
___security_check_cookie:
    .byte 0x3b, 0x0d                    # cmp ecx, [cookie]
    .long ___security_cookie
    .byte 0x75, 0x02                    # jne past the return
    .byte 0xf3, 0xc3                    # rep ret
    .byte 0xe9
    .long ___report_gsfailure - . - 4

    .p2align 4, 0xcc
___report_gsfailure:
    push ebp
    .byte 0x8b, 0xec
    mov dword ptr [_failed], ecx
    push 0xc0000409
    call dword ptr [__imp__GetCurrentProcess@0]
    push eax
    call dword ptr [__imp__TerminateProcess@8]
    pop ebp
    ret

    .p2align 4, 0xcc
_watch:
    .byte 0x3b, 0x0d
    .long _level
    .byte 0x75, 0x02
    .byte 0xf3, 0xc3
    .byte 0xe9
    .long _changed - . - 4

    .p2align 4, 0xcc
_changed:
    mov dword ptr [_level], ecx
    ret

    .p2align 4, 0xcc
_user:
    mov ecx, dword ptr [esp + 4]
    call _watch
    mov eax, dword ptr [_level]
    ret

    .p2align 4, 0xcc
_scratch:
    push ebp
    .byte 0x8b, 0xec
    push esi
    mov esi, dword ptr [ebp + 12]
    lea eax, [esi + 8]
    call _probe
    .byte 0x8b, 0xc4                    # mov eax, esp
    push esi
    push dword ptr [ebp + 8]
    push eax
    call dword ptr [__imp__Fill]
    add esp, 12
    lea esp, [ebp - 4]
    pop esi
    pop ebp
    ret

    .p2align 4, 0xcc
_probe:
    .byte 0xe9
    .long __chkstk - . - 4

    .p2align 4, 0xcc
    .globl _start
_start:
    push 0
    push 0
    call _scratch
    call _user
    call _work
    add esp, 8
    ret

    .section .rdata,"dr"
    .globl __load_config_used
    .p2align 2
__load_config_used:
    .long 0x48
    .zero 0x38
    .long ___security_cookie
    .zero 8

    .data
    .p2align 2
___security_cookie:
    .long 0xbb40e64e
_level:
    .long 3
_failed:
    .long 0
