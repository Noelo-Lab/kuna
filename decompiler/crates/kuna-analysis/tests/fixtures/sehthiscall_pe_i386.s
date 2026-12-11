# kuna fixture: MSVC 8 `/O2 /GS /EHsc` __thiscall methods under an SEH frame
# and a /GS cookie whose callees pop their own arguments (`ret 8`), and whose
# destructor frees through an import (GH-2121). Hand-written after the
# compiler's prologue and epilogue: `push -1; push handler; mov eax,fs:[0];
# push eax; ...; push <cookie>; lea eax,[esp+k]; mov fs:[0],eax`.
#   dtor    (0x401000): Guard::~Guard, `if (p && --p->refs == 0) delete p`,
#                       through the `??3@YAXPAX@Z` (__cdecl) import slot.
#   runseh  (0x401020): int Engine::RunSEH(unsigned char flag, unsigned *out):
#                       Guard g(Acquire(pad[12], flag)); char buf[32] under /GS;
#                       if (out[3] & 4) Handle(&flag, buf); return buf[0]+buf[1].
#   runseh2 (0x4010e0): int Engine::RunSEH2(float *pt): if (Check(1, 0) &&
#                       pad[15] <= 0 && !(pt[3] & 2) && r = pt[4] && pt[0] != 0)
#                       { Guard g(r); Handle(pt, r); } return 0.
#   runseh3 (0x401170): int Engine::RunSEH3(int *pt): the same frame around
#                       Check(1, 0), Holder::~Holder and a read of pt.
#   hdtor   (0x4011d0): Holder::~Holder, `Release(h)` through the
#                       `?Release@@YGXPAX@Z` (__stdcall) import slot.
#   Check, Acquire and Handle are __thiscall and end in `ret 8`.
#   runseh4 (0x401330), runseh5 (0x401390): RunSEH3's frame around Check(1, 0)
#                       and one more destructor:
#   wdtor   (0x4013f0): Waiter::~Waiter, framed, `_Check_C_return(h)` (0x401410),
#                       which calls `std::_Throw_C_error` (msvcp140,
#                       [[noreturn]]; no cleanup follows the call).
#   gdtor   (0x401430): Gauge::~Gauge, framed, `Publish(this)` (0x401440), which
#                       calls `int __fastcall Report(float, int)`: MSVC passes
#                       the float on the stack and Report pops it.
#   runseh6 (0x401460): the same frame around Check(1, 0) and
#   fdtor   (0x4014c0): Failer::~Failer, wdtor's shape through `CheckFail(h)`
#                       (0x4014e0), which calls `?Fail@@YAXH@Z`: it does not
#                       return, is on no no-return list, and no cleanup follows.
#
# Build (Ubuntu clang 21.1.8, llvm-dlltool 21, LLD 21.1.8; /Brepro makes it
# byte-reproducible):
#   llvm-dlltool -m i386 -d msvcr80.def -l msvcr80.lib
#   llvm-dlltool -m i386 -d msvcp140.def -l msvcp140.lib
#   llvm-dlltool -m i386 -d refcount.def -l refcount.lib
#   llvm-dlltool -m i386 -k -d kernel32.def -l kernel32.lib
#   clang --target=i686-pc-windows-msvc -c sehthiscall_pe_i386.s -o s.obj
#   lld-link /nologo /entry:start /subsystem:console /nodefaultlib /base:0x400000 \
#     /fixed /safeseh:no /opt:noref /Brepro /out:sehthiscall_pe_i386.exe s.obj \
#     msvcr80.lib msvcp140.lib refcount.lib kernel32.lib
# The .def files are `LIBRARY <dll>`, `EXPORTS`, then one name per line:
#   msvcr80.dll: ??3@YAXPAX@Z, __CxxFrameHandler3; msvcp140.dll:
#   ?_Throw_C_error@std@@YAXH@Z; refcount.dll: ?Release@@YGXPAX@Z,
#   ?Report@@YIHMH@Z, ?Fail@@YAXH@Z; kernel32.dll: GetCurrentProcess@0,
#   TerminateProcess@8.
# A handler or funcinfo address is pushed as `.byte 0x68; .long label`, which
# the assembler takes where `push offset label` has no relocation.
    .intel_syntax noprefix
    .text
_dtor:
    mov eax, dword ptr [ecx]
    test eax, eax
    je 1f
    add dword ptr [eax + 4], -1
    jne 1f
    push eax
    call dword ptr ["__imp_??3@YAXPAX@Z"]
    pop ecx
1:
    ret

    .p2align 4, 0xcc
_runseh:
    push -1
    .byte 0x68
    .long _ehh_runseh
    mov eax, dword ptr fs:[0]
    push eax
    sub esp, 0x28
    mov eax, dword ptr [___security_cookie]
    xor eax, esp
    mov dword ptr [esp + 0x24], eax
    push esi
    mov eax, dword ptr [___security_cookie]
    xor eax, esp
    push eax
    lea eax, [esp + 0x30]
    mov dword ptr fs:[0], eax
    mov esi, ecx
    mov eax, dword ptr [esi + 0x30]
    movzx ecx, byte ptr [esp + 0x40]
    push ecx
    push eax
    mov ecx, esi
    call _acquire
    mov dword ptr [esp + 8], eax
    mov al, byte ptr [esp + 0x40]
    mov byte ptr [esp + 0xc], al
    mov eax, dword ptr [esp + 0x44]
    mov dword ptr [esp + 0x38], 0
    test byte ptr [eax + 0xc], 4
    je 2f
    mov cl, byte ptr [eax]
    lea edx, [esp + 0xc]
    push edx
    lea eax, [esp + 0x44]
    push eax
    mov byte ptr [esp + 0x15], cl
    mov ecx, esi
    call _handle
2:
    movsx esi, byte ptr [esp + 0xd]
    movsx eax, byte ptr [esp + 0xc]
    lea ecx, [esp + 8]
    add esi, eax
    mov dword ptr [esp + 0x38], -1
    call _dtor
    mov eax, esi
    mov ecx, dword ptr [esp + 0x30]
    mov dword ptr fs:[0], ecx
    pop ecx
    pop esi
    mov ecx, dword ptr [esp + 0x24]
    xor ecx, esp
    call _check_cookie
    add esp, 0x34
    ret 8

    .p2align 4, 0xcc
_runseh2:
    push -1
    .byte 0x68
    .long _ehh_runseh2
    mov eax, dword ptr fs:[0]
    push eax
    push esi
    mov eax, dword ptr [___security_cookie]
    xor eax, esp
    push eax
    lea eax, [esp + 8]
    mov dword ptr fs:[0], eax
    mov esi, ecx
    push 0
    push 1
    call _check
    test eax, eax
    je 3f
    cmp dword ptr [esi + 0x3c], 0
    jg 3f
    mov edx, dword ptr [esp + 0x18]
    test byte ptr [edx + 0xc], 2
    jne 3f
    mov ecx, dword ptr [edx + 0x10]
    test ecx, ecx
    je 3f
    fldz
    fcomp dword ptr [edx]
    fnstsw ax
    test ah, 0x44
    jnp 3f
    mov dword ptr [esp + 0x18], ecx
    push ecx
    push edx
    mov ecx, esi
    mov dword ptr [esp + 0x18], 0
    call _handle
    lea ecx, [esp + 0x18]
    mov dword ptr [esp + 0x10], -1
    call _dtor
3:
    xor eax, eax
    mov ecx, dword ptr [esp + 8]
    mov dword ptr fs:[0], ecx
    pop ecx
    pop esi
    add esp, 0xc
    ret 4

    .p2align 4, 0xcc
_runseh3:
    push -1
    .byte 0x68
    .long _ehh_runseh2
    mov eax, dword ptr fs:[0]
    push eax
    push esi
    mov eax, dword ptr [___security_cookie]
    xor eax, esp
    push eax
    lea eax, [esp + 8]
    mov dword ptr fs:[0], eax
    mov esi, ecx
    push 0
    push 1
    call _check
    lea ecx, [esi + 0x40]
    mov dword ptr [esp + 0x10], 0
    call _hdtor
    mov eax, dword ptr [esp + 0x18]
    mov eax, dword ptr [eax]
    mov ecx, dword ptr [esp + 8]
    mov dword ptr fs:[0], ecx
    pop ecx
    pop esi
    add esp, 0xc
    ret 4

    .p2align 4, 0xcc
_hdtor:
    push dword ptr [ecx]
    call dword ptr ["__imp_?Release@@YGXPAX@Z"]
    ret

    .p2align 4, 0xcc
_check:
    mov eax, dword ptr [ecx + 0x30]
    mov ecx, dword ptr [esp + 8]
    add ecx, dword ptr [esp + 4]
    add eax, ecx
    ret 8

    .p2align 4, 0xcc
_acquire:
    xor eax, eax
    cmp dword ptr [esp + 8], eax
    je 5f
    mov eax, dword ptr [esp + 4]
5:
    ret 8

    .p2align 4, 0xcc
_handle:
    mov eax, dword ptr [esp + 4]
    mov edx, dword ptr [esp + 8]
    mov dword ptr [ecx + 0x158], eax
    mov dword ptr [eax + 0x10], edx
    ret 8

    .p2align 4, 0xcc
_check_cookie:
    cmp ecx, dword ptr [___security_cookie]
    jne 6f
    rep ret
6:
    jmp _report_gsfailure

    .p2align 4, 0xcc
_report_gsfailure:
    push ebp
    mov ebp, esp
    sub esp, 0x328
    mov dword ptr [_gs_eax], eax
    call dword ptr [__imp__GetCurrentProcess@0]
    push 0xc0000409
    push eax
    call dword ptr [__imp__TerminateProcess@8]
    leave
    ret

    .p2align 4, 0xcc
_unwind_runseh:
    lea ecx, [ebp - 0x34]
    jmp _dtor

    .p2align 4, 0xcc
_ehh_runseh:
    mov edx, dword ptr [esp + 8]
    lea eax, [edx + 0xc]
    mov ecx, dword ptr [edx - 0x38]
    xor ecx, eax
    call _check_cookie
    mov ecx, dword ptr [edx - 4]
    xor ecx, eax
    call _check_cookie
    .byte 0xb8
    .long _funcinfo_runseh
    jmp dword ptr [__imp____CxxFrameHandler3]

    .p2align 4, 0xcc
_unwind_runseh2:
    lea ecx, [ebp + 8]
    jmp _dtor

    .p2align 4, 0xcc
_ehh_runseh2:
    mov edx, dword ptr [esp + 8]
    lea eax, [edx + 0xc]
    mov ecx, dword ptr [edx - 0xc]
    xor ecx, eax
    call _check_cookie
    .byte 0xb8
    .long _funcinfo_runseh2
    jmp dword ptr [__imp____CxxFrameHandler3]

    .p2align 4, 0xcc
    .globl _start
_start:
    lea ecx, [_engine]
    lea eax, [_out]
    push eax
    push 1
    call _runseh
    lea ecx, [_engine]
    lea eax, [_pt]
    push eax
    call _runseh2
    lea ecx, [_engine]
    lea eax, [_pt]
    push eax
    call _runseh3
    lea ecx, [_engine]
    lea eax, [_pt]
    push eax
    call _runseh4
    lea ecx, [_engine]
    lea eax, [_pt]
    push eax
    call _runseh5
    ret

    .p2align 4, 0xcc
_runseh4:
    push -1
    .byte 0x68
    .long _ehh_runseh2
    mov eax, dword ptr fs:[0]
    push eax
    push esi
    mov eax, dword ptr [___security_cookie]
    xor eax, esp
    push eax
    lea eax, [esp + 8]
    mov dword ptr fs:[0], eax
    mov esi, ecx
    push 0
    push 1
    call _check
    lea ecx, [esi + 0x44]
    mov dword ptr [esp + 0x10], 0
    call _wdtor
    mov eax, dword ptr [esp + 0x18]
    mov eax, dword ptr [eax]
    mov ecx, dword ptr [esp + 8]
    mov dword ptr fs:[0], ecx
    pop ecx
    pop esi
    add esp, 0xc
    ret 4

    .p2align 4, 0xcc
_runseh5:
    push -1
    .byte 0x68
    .long _ehh_runseh2
    mov eax, dword ptr fs:[0]
    push eax
    push esi
    mov eax, dword ptr [___security_cookie]
    xor eax, esp
    push eax
    lea eax, [esp + 8]
    mov dword ptr fs:[0], eax
    mov esi, ecx
    push 0
    push 1
    call _check
    lea ecx, [esi + 0x44]
    mov dword ptr [esp + 0x10], 0
    call _gdtor
    mov eax, dword ptr [esp + 0x18]
    mov eax, dword ptr [eax]
    mov ecx, dword ptr [esp + 8]
    mov dword ptr fs:[0], ecx
    pop ecx
    pop esi
    add esp, 0xc
    ret 4

    .p2align 4, 0xcc
_wdtor:
    push ebp
    mov ebp, esp
    push ecx
    mov dword ptr [ebp - 4], ecx
    push dword ptr [ecx]
    call _check_c_return
    add esp, 4
    mov esp, ebp
    pop ebp
    ret

    .p2align 4, 0xcc
_check_c_return:
    push ebp
    mov ebp, esp
    cmp dword ptr [ebp + 8], 0
    je 7f
    push dword ptr [ebp + 8]
    call dword ptr ["__imp_?_Throw_C_error@std@@YAXH@Z"]
7:
    mov eax, dword ptr [ebp + 8]
    pop ebp
    ret

    .p2align 4, 0xcc
_gdtor:
    push ebp
    mov ebp, esp
    push ecx
    call _publish
    add esp, 4
    mov esp, ebp
    pop ebp
    ret

    .p2align 4, 0xcc
_publish:
    push ebp
    mov ebp, esp
    mov eax, dword ptr [ebp + 8]
    push dword ptr [eax + 4]
    mov ecx, dword ptr [eax + 8]
    call dword ptr ["__imp_?Report@@YIHMH@Z"]
    pop ebp
    ret

    .p2align 4, 0xcc
_runseh6:
    push -1
    .byte 0x68
    .long _ehh_runseh2
    mov eax, dword ptr fs:[0]
    push eax
    push esi
    mov eax, dword ptr [___security_cookie]
    xor eax, esp
    push eax
    lea eax, [esp + 8]
    mov dword ptr fs:[0], eax
    mov esi, ecx
    push 0
    push 1
    call _check
    lea ecx, [esi + 0x44]
    mov dword ptr [esp + 0x10], 0
    call _fdtor
    mov eax, dword ptr [esp + 0x18]
    mov eax, dword ptr [eax]
    mov ecx, dword ptr [esp + 8]
    mov dword ptr fs:[0], ecx
    pop ecx
    pop esi
    add esp, 0xc
    ret 4

    .p2align 4, 0xcc
_fdtor:
    push ebp
    mov ebp, esp
    push ecx
    mov dword ptr [ebp - 4], ecx
    push dword ptr [ecx]
    call _check_fail
    add esp, 4
    mov esp, ebp
    pop ebp
    ret

    .p2align 4, 0xcc
_check_fail:
    push ebp
    mov ebp, esp
    cmp dword ptr [ebp + 8], 0
    je 8f
    push dword ptr [ebp + 8]
    call dword ptr ["__imp_?Fail@@YAXH@Z"]
8:
    mov eax, dword ptr [ebp + 8]
    pop ebp
    ret

    .data
___security_cookie:
    .long 0xbb40e64e
_gs_eax:
    .long 0
_funcinfo_runseh:
    .long 0x19930522, 1, _unwind_map_runseh, 0, 0, 0, 0, 0, 0
_unwind_map_runseh:
    .long -1, _unwind_runseh
_funcinfo_runseh2:
    .long 0x19930522, 1, _unwind_map_runseh2, 0, 0, 0, 0, 0, 0
_unwind_map_runseh2:
    .long -1, _unwind_runseh2
_out:
    .long 0, 0, 0, 4
_pt:
    .long 0, 0, 0, 0, 0
_engine:
    .zero 0x160
