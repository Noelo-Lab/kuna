# kuna fixture: a `/GS` function with a frame over a page, and the two
# statically linked C runtime helpers MSVC calls from one, with no symbols.
#   work    (0x140001000): `int Work(const char *s)`: char buf[0x2000];
#                       `Fill(buf, s, 0x2000)` (fill.dll) then `return buf[0]`.
#                       The prologue calls __chkstk and stores the cookie, the
#                       epilogue calls __security_check_cookie.
#   __chkstk (0x140001060): the stack probe of the x64 runtime.
#   __security_check_cookie (0x1400010b0): compares RCX with the SecurityCookie
#                       the load configuration names, tests that its top 16 bits
#                       are clear, else jumps to __report_gsfailure.
#   __report_gsfailure (0x1400010d0): stores the failing value and terminates.
#
# Build (Ubuntu clang 21.1.8, llvm-dlltool 21, LLD 21.1.8; /Brepro makes it
# byte-reproducible):
#   llvm-dlltool -m i386:x86-64 -d fill.def -l fill.lib
#   llvm-dlltool -m i386:x86-64 -d kernel32.def -l kernel32.lib
#   clang --target=x86_64-pc-windows-msvc -c crtnames_pe_x64.s -o c.obj
#   lld-link /nologo /entry:start /subsystem:console /nodefaultlib \
#     /base:0x140000000 /fixed /opt:noref /Brepro /out:crtnames_pe_x64.exe \
#     c.obj fill.lib kernel32.lib
# The .def files are `LIBRARY <dll>`, `EXPORTS`, then one name per line:
#   fill.dll: Fill; kernel32.dll: GetCurrentProcess, TerminateProcess.
# Where the assembler would pick another encoding than MSVC, the instruction is
# spelled as bytes.
    .intel_syntax noprefix
    .text
work:
    .seh_proc work
    push rbx
    .seh_pushreg rbx
    mov eax, 0x2030
    call __chkstk
    .byte 0x48, 0x2b, 0xe0              # sub rsp, rax
    .seh_stackalloc 0x2030
    .seh_endprologue
    mov rax, qword ptr [rip + __security_cookie]
    .byte 0x48, 0x33, 0xc4              # xor rax, rsp
    mov qword ptr [rsp + 0x2020], rax
    mov rdx, rcx
    lea rcx, [rsp + 0x20]
    mov r8d, 0x2000
    call qword ptr [rip + __imp_Fill]
    movsx eax, byte ptr [rsp + 0x20]
    mov rcx, qword ptr [rsp + 0x2020]
    .byte 0x48, 0x33, 0xcc              # xor rcx, rsp
    call __security_check_cookie
    add rsp, 0x2030
    pop rbx
    ret
    .seh_endproc

    .p2align 4, 0xcc
__chkstk:
    sub rsp, 0x10
    mov qword ptr [rsp], r10
    mov qword ptr [rsp + 8], r11
    .byte 0x4d, 0x33, 0xdb              # xor r11, r11
    lea r10, [rsp + 0x18]
    .byte 0x4c, 0x2b, 0xd0              # sub r10, rax
    cmovb r10, r11
    mov r11, qword ptr gs:[0x10]
    .byte 0x4d, 0x3b, 0xd3              # cmp r10, r11
    jae 2f
    and r10w, 0xf000
1:
    lea r11, [r11 - 0x1000]
    mov byte ptr [r11], 0
    .byte 0x4d, 0x3b, 0xd3              # cmp r10, r11
    jne 1b
2:
    mov r10, qword ptr [rsp]
    mov r11, qword ptr [rsp + 8]
    add rsp, 0x10
    ret

    .p2align 4, 0xcc
__security_check_cookie:
    .byte 0x48, 0x3b, 0x0d              # cmp rcx, [rip + cookie]
    .long __security_cookie - . - 4
    jne 2f
    rol rcx, 16
    test cx, 0xffff
    jne 1f
    ret
1:
    ror rcx, 16
2:
    .byte 0xe9
    .long __report_gsfailure - . - 4

    .p2align 4, 0xcc
__report_gsfailure:
    .seh_proc __report_gsfailure
    sub rsp, 0x28
    .seh_stackalloc 0x28
    .seh_endprologue
    mov qword ptr [rip + failed], rcx
    call qword ptr [rip + __imp_GetCurrentProcess]
    mov rcx, rax
    mov edx, 0xc0000409
    call qword ptr [rip + __imp_TerminateProcess]
    add rsp, 0x28
    ret
    .seh_endproc

    .p2align 4, 0xcc
    .globl start
start:
    .seh_proc start
    sub rsp, 0x28
    .seh_stackalloc 0x28
    .seh_endprologue
    xor ecx, ecx
    call work
    add rsp, 0x28
    ret
    .seh_endproc

    .section .rdata,"dr"
    .globl _load_config_used
    .p2align 3
_load_config_used:
    .long 0x70
    .zero 0x54
    .quad __security_cookie
    .zero 16

    .data
    .p2align 3
__security_cookie:
    .quad 0x2b992ddfa232
failed:
    .quad 0
