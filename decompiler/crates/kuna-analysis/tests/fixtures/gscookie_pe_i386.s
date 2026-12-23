# kuna fixture: MSVC `/O2 /GS /EHsc` x86 code around the `/GS` cookie check,
# written after the VS2015-2019 CRT's `__security_check_cookie`,
# `__report_gsfailure` and `__raise_securityfailure` and after the launch
# helper of `std::thread`.
#   launch  (0x401000): `void __stdcall Launch(Fn *fn)` under an SEH frame:
#                       `p = Alloc(8); *p = *fn; h = _beginthreadex(0, 0,
#                       Entry, p, 0, &id)`, h kept in the lowest local;
#                       `if (!h) { id = 0; std::_Throw_Cpp_error(6); }`,
#                       `if (!id || _Thrd_detach(h, id))
#                       std::_Throw_Cpp_error(1);` (msvcp140, [[noreturn]], no
#                       cleanup after the call). The epilogue pops ESI and the
#                       SEH cookie push, so ESP at the cookie check points at h.
#   total   (0x4010c0): `int __cdecl Total(const char *s)`: char buf[16];
#                       `n = Copy(buf, s)` kept in the lowest local; returns
#                       `buf[0] + n`, so ESP at the cookie check points at n.
#   __security_check_cookie (0x401100): `cmp ecx,[cookie]; jne +1; ret;
#                       jmp __report_gsfailure`.
#   __report_gsfailure (0x401110): `__fastfail(2)` where the processor has it;
#                       else the registers, the flags (`pushfd; pop [ctx]`),
#                       the caller's EBP, return address and stack pointer
#                       (`lea eax,[ebp+8]`) into a global CONTEXT, then
#   __raise_securityfailure (0x4011a0): UnhandledExceptionFilter and
#                       TerminateProcess.
#   Copy (0x4011d0), Alloc (0x4011f0) and Entry (0x401200) are plain helpers.
#   total_ilt (0x401240): total as an incremental (/INCREMENTAL) link builds
#                       it: the call goes to a `jmp` stub (0x401280) in front of
#                       a copy of the check (`jne +2; rep ret`), whose jump
#                       reaches __report_gsfailure through another stub.
#   look    (0x4012a0): the check's bytes, comparing the same cookie, but its
#                       `jmp` goes to take (0x4012b0), which reads [esp+4] and
#                       returns it plus ECX. user (0x4012c0) calls look with
#                       `mov [esp],7`, so 7 is a real argument.
#
# Build (Ubuntu clang 21.1.8, llvm-dlltool 21, LLD 21.1.8; /Brepro makes it
# byte-reproducible):
#   llvm-dlltool -m i386 -d crtrun.def -l crtrun.lib
#   llvm-dlltool -m i386 -d msvcp140.def -l msvcp140.lib
#   llvm-dlltool -m i386 -k -d kernel32.def -l kernel32.lib
#   clang --target=i686-pc-windows-msvc -c gscookie_pe_i386.s -o g.obj
#   lld-link /nologo /entry:start /subsystem:console /nodefaultlib /base:0x400000 \
#     /fixed /safeseh:no /opt:noref /Brepro /out:gscookie_pe_i386.exe g.obj \
#     crtrun.lib msvcp140.lib kernel32.lib
# The .def files are `LIBRARY <dll>`, `EXPORTS`, then one name per line:
#   crtrun.def is api-ms-win-crt-runtime-l1-1-0.dll: _beginthreadex;
#   msvcp140.dll: ?_Throw_Cpp_error@std@@YAXH@Z, _Thrd_detach;
#   kernel32.dll: IsProcessorFeaturePresent@4,
#   SetUnhandledExceptionFilter@4, UnhandledExceptionFilter@4,
#   GetCurrentProcess@0, TerminateProcess@8.
# An address is pushed as `.byte 0x68; .long label`, and the cookie check is
# spelled as bytes so the assembler keeps MSVC's encoding.
    .intel_syntax noprefix
    .text
_launch:
    push ebp
    mov ebp, esp
    push -1
    .byte 0x68
    .long _ehh_launch
    mov eax, dword ptr fs:[0]
    push eax
    sub esp, 0x10
    mov eax, dword ptr [___security_cookie]
    xor eax, ebp
    mov dword ptr [ebp - 0x10], eax
    push esi
    push eax
    lea eax, [ebp - 0xc]
    mov dword ptr fs:[0], eax
    mov eax, dword ptr [ebp + 8]
    push 8
    mov esi, dword ptr [eax]
    call _alloc
    add esp, 4
    mov dword ptr [ebp - 0x14], eax
    mov dword ptr [eax], esi
    lea ecx, [ebp - 0x18]
    mov dword ptr [ebp - 4], 0
    push ecx
    push 0
    push eax
    .byte 0x68
    .long _entry
    push 0
    push 0
    call dword ptr [__imp___beginthreadex]
    add esp, 0x18
    mov dword ptr [ebp - 0x1c], eax
    test eax, eax
    je 2f
    mov dword ptr [ebp - 4], 1
    mov ecx, dword ptr [ebp - 0x18]
    test ecx, ecx
    je 1f
    push ecx
    push eax
    call dword ptr [__imp___Thrd_detach]
    add esp, 8
    test eax, eax
    je 3f
1:
    push 1
    call dword ptr ["__imp_?_Throw_Cpp_error@std@@YAXH@Z"]
2:
    push 6
    mov dword ptr [ebp - 0x18], 0
    call dword ptr ["__imp_?_Throw_Cpp_error@std@@YAXH@Z"]
3:
    mov ecx, dword ptr [ebp - 0xc]
    mov dword ptr fs:[0], ecx
    pop ecx
    pop esi
    mov ecx, dword ptr [ebp - 0x10]
    xor ecx, ebp
    call ___security_check_cookie
    mov esp, ebp
    pop ebp
    ret 4

    .p2align 4, 0xcc
_total:
    push ebp
    mov ebp, esp
    sub esp, 0x18
    mov eax, dword ptr [___security_cookie]
    xor eax, ebp
    mov dword ptr [ebp - 4], eax
    push dword ptr [ebp + 8]
    lea eax, [ebp - 0x14]
    push eax
    call _copy
    add esp, 8
    mov dword ptr [ebp - 0x18], eax
    movsx eax, byte ptr [ebp - 0x14]
    add eax, dword ptr [ebp - 0x18]
    mov ecx, dword ptr [ebp - 4]
    xor ecx, ebp
    call ___security_check_cookie
    mov esp, ebp
    pop ebp
    ret

    .p2align 4, 0xcc
___security_check_cookie:
    .byte 0x3b, 0x0d
    .long ___security_cookie
    .byte 0x75, 0x01
    .byte 0xc3
    .byte 0xe9
    .long ___report_gsfailure - . - 4

    .p2align 4, 0xcc
___report_gsfailure:
    push ebp
    mov ebp, esp
    sub esp, 0x324
    push 0x17
    call dword ptr [__imp__IsProcessorFeaturePresent@4]
    test eax, eax
    je 4f
    push 2
    pop ecx
    int 0x29
4:
    mov dword ptr [_ctx + 0xb0], eax
    mov dword ptr [_ctx + 0xac], ecx
    mov dword ptr [_ctx + 0xa8], edx
    mov dword ptr [_ctx + 0xa4], ebx
    mov dword ptr [_ctx + 0xa0], esi
    mov dword ptr [_ctx + 0x9c], edi
    pushfd
    pop dword ptr [_ctx + 0xc0]
    mov eax, dword ptr [ebp]
    mov dword ptr [_ctx + 0xb4], eax
    mov eax, dword ptr [ebp + 4]
    mov dword ptr [_ctx + 0xb8], eax
    lea eax, [ebp + 8]
    mov dword ptr [_ctx + 0xc4], eax
    mov eax, dword ptr [_ctx + 0xb8]
    mov dword ptr [_exc + 0xc], eax
    mov dword ptr [_exc], 0xc0000409
    mov dword ptr [_exc + 4], 1
    .byte 0x68
    .long _exc_ptrs
    call ___raise_securityfailure
    leave
    ret

    .p2align 4, 0xcc
___raise_securityfailure:
    push ebp
    mov ebp, esp
    push 0
    call dword ptr [__imp__SetUnhandledExceptionFilter@4]
    push dword ptr [ebp + 8]
    call dword ptr [__imp__UnhandledExceptionFilter@4]
    push 0xc0000409
    call dword ptr [__imp__GetCurrentProcess@0]
    push eax
    call dword ptr [__imp__TerminateProcess@8]
    pop ebp
    ret

    .p2align 4, 0xcc
_copy:
    mov ecx, dword ptr [esp + 8]
    mov edx, dword ptr [esp + 4]
    xor eax, eax
5:
    mov al, byte ptr [ecx]
    mov byte ptr [edx], al
    inc ecx
    inc edx
    test al, al
    jne 5b
    mov eax, edx
    sub eax, dword ptr [esp + 4]
    ret

    .p2align 4, 0xcc
_alloc:
    mov eax, dword ptr [esp + 4]
    lea eax, [eax + _heap - 8]
    ret

    .p2align 4, 0xcc
_entry:
    xor eax, eax
    ret 4

    .p2align 4, 0xcc
_ehh_launch:
    xor eax, eax
    ret

    .p2align 4, 0xcc
    .globl _start
_start:
    .byte 0x68
    .long _heap
    call _launch
    .byte 0x68
    .long _text
    call _total
    add esp, 4
    ret

    .p2align 4, 0xcc
_total_ilt:
    push ebp
    mov ebp, esp
    sub esp, 0x18
    mov eax, dword ptr [___security_cookie]
    xor eax, ebp
    mov dword ptr [ebp - 4], eax
    push dword ptr [ebp + 8]
    lea eax, [ebp - 0x14]
    push eax
    call _copy
    add esp, 8
    mov dword ptr [ebp - 0x18], eax
    movsx eax, byte ptr [ebp - 0x14]
    add eax, dword ptr [ebp - 0x18]
    mov ecx, dword ptr [ebp - 4]
    xor ecx, ebp
    call _ilt_check
    mov esp, ebp
    pop ebp
    ret

    .p2align 4, 0xcc
_ilt_check:
    .byte 0xe9
    .long _check_ilt - . - 4
_ilt_report:
    .byte 0xe9
    .long ___report_gsfailure - . - 4

    .p2align 4, 0xcc
_check_ilt:
    .byte 0x3b, 0x0d
    .long ___security_cookie
    .byte 0x75, 0x02
    .byte 0xf3, 0xc3
    .byte 0xe9
    .long _ilt_report - . - 4

    .p2align 4, 0xcc
_look:
    .byte 0x3b, 0x0d
    .long ___security_cookie
    .byte 0x75, 0x01
    .byte 0xc3
    .byte 0xe9
    .long _take - . - 4

    .p2align 4, 0xcc
_take:
    mov eax, dword ptr [esp + 4]
    add eax, ecx
    ret

    .p2align 4, 0xcc
_user:
    push ebp
    mov ebp, esp
    sub esp, 8
    mov dword ptr [esp], 7
    mov ecx, dword ptr [ebp + 8]
    call _look
    mov esp, ebp
    pop ebp
    ret

    .data
___security_cookie:
    .long 0xbb40e64e
_text:
    .asciz "kuna"
    .p2align 2
_heap:
    .long 0, 0
_exc_ptrs:
    .long _exc, _ctx
_exc:
    .zero 0x50
_ctx:
    .zero 0x2cc
