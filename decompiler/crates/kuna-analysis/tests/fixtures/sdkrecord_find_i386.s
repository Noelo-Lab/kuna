# sdkrecord fixture: a directory walk written the way an unoptimizing
# compiler lays it out, with one find record that FindFirstFileA or
# FindNextFileA fills on each turn of the loop.
#   walk(src, depth): copy src, append "\\*.*", zero the record, then
#   loop: h ? FindNextFileA(h,&fd) : FindFirstFileA(dst,&fd); skip "." and
#   ".."; rebuild dst from src and fd.cFileName; a directory recurses and
#   calls enter(dst), anything else calls visit(dst,&fd).
# Built with Ubuntu clang 14.0.0, llvm-dlltool 14 and lld-link (the Rust
# toolchain's `rust-lld -flavor link`):
#   llvm-dlltool -m i386 -k -d kernel32_i386.def -l kernel32_i386.lib
#   llvm-dlltool -m i386 -k -d msvcrt_i386.def -l msvcrt_i386.lib
#   clang --target=i686-pc-windows-msvc -c sdkrecord_find_i386.s -o find.obj
#   lld-link /entry:start /subsystem:console /nodefaultlib /safeseh:no find.obj kernel32_i386.lib msvcrt_i386.lib /out:sdkrecord_find_i386.exe
# kernel32_i386.def is `LIBRARY kernel32.dll`, `EXPORTS`, `FindFirstFileA@8`,
# `FindNextFileA@8`, `FindClose@4`, `lstrcpyA@8`; msvcrt_i386.def is
# `LIBRARY msvcrt.dll`, `EXPORTS`, `memset`, `strcpy`, `strcat`, `strlen`.
        .intel_syntax noprefix
        .text
        .globl _start
_visit:
        mov eax, dword ptr [esp+8]
        mov eax, dword ptr [eax+0x20]
        add dword ptr [_found], eax
        ret
_enter:
        mov eax, dword ptr [esp+4]
        movsx eax, byte ptr [eax]
        add dword ptr [_found], eax
        ret
_walk:
        push ebp
        mov ebp, esp
        sub esp, 0x25c
        cmp dword ptr [ebp+0xc], 0
        jle .Ldone
        cmp dword ptr [ebp+8], 0
        je .Ldone
        mov eax, dword ptr [ebp+8]
        movsx ecx, byte ptr [eax]
        test ecx, ecx
        je .Ldone
        mov edx, dword ptr [ebp+8]
        push edx
        lea eax, [ebp-0x25c]
        push eax
        call dword ptr [__imp__strcpy]
        add esp, 8
        lea ecx, [ebp-0x25c]
        push ecx
        call dword ptr [__imp__strlen]
        add esp, 4
        movsx edx, byte ptr [ebp+eax-0x25d]
        cmp edx, 0x5c
        je .Lslash1
        .byte 0x68
        .long _bs
        lea eax, [ebp-0x25c]
        push eax
        call dword ptr [__imp__strcat]
        add esp, 8
.Lslash1:
        .byte 0x68
        .long _stars
        lea ecx, [ebp-0x25c]
        push ecx
        call dword ptr [__imp__strcat]
        add esp, 8
        push 0x140
        push 0
        lea edx, [ebp-0x144]
        push edx
        call dword ptr [__imp__memset]
        add esp, 0xc
        mov dword ptr [ebp-4], 0
.Lagain:
        cmp dword ptr [ebp-4], 0
        jne .Lnext
        lea eax, [ebp-0x144]
        push eax
        lea ecx, [ebp-0x25c]
        push ecx
        call dword ptr [__imp__FindFirstFileA@8]
        mov dword ptr [ebp-4], eax
        cmp dword ptr [ebp-4], -1
        jne .Lvalid
        mov dword ptr [ebp-4], 0
.Lvalid:
        cmp dword ptr [ebp-4], 0
        jne .Lfirst
        jmp .Lfinish
.Lfirst:
        jmp .Lbody
.Lnext:
        lea edx, [ebp-0x144]
        push edx
        mov eax, dword ptr [ebp-4]
        push eax
        call dword ptr [__imp__FindNextFileA@8]
        test eax, eax
        jne .Lbody
        jmp .Lfinish
.Lbody:
        movsx ecx, byte ptr [ebp-0x118]
        cmp ecx, 0x2e
        jne .Lname
        movsx edx, byte ptr [ebp-0x117]
        test edx, edx
        jne .Ldot2
        jmp .Lagain
.Ldot2:
        movsx eax, byte ptr [ebp-0x117]
        cmp eax, 0x2e
        jne .Lname
        movsx ecx, byte ptr [ebp-0x116]
        test ecx, ecx
        jne .Lname
        jmp .Lagain
.Lname:
        mov edx, dword ptr [ebp+8]
        push edx
        lea eax, [ebp-0x25c]
        push eax
        call dword ptr [__imp__lstrcpyA@8]
        lea ecx, [ebp-0x25c]
        push ecx
        call dword ptr [__imp__strlen]
        add esp, 4
        movsx edx, byte ptr [ebp+eax-0x25d]
        cmp edx, 0x5c
        je .Lslash2
        .byte 0x68
        .long _bs
        lea eax, [ebp-0x25c]
        push eax
        call dword ptr [__imp__strcat]
        add esp, 8
.Lslash2:
        lea ecx, [ebp-0x118]
        push ecx
        lea edx, [ebp-0x25c]
        push edx
        call dword ptr [__imp__strcat]
        add esp, 8
        mov eax, dword ptr [ebp-0x144]
        and eax, 0x10
        je .Lfile
        mov ecx, dword ptr [ebp+0xc]
        sub ecx, 1
        push ecx
        lea edx, [ebp-0x25c]
        push edx
        call _walk
        add esp, 8
        lea eax, [ebp-0x25c]
        push eax
        call _enter
        add esp, 4
        jmp .Lturn
.Lfile:
        lea ecx, [ebp-0x144]
        push ecx
        lea edx, [ebp-0x25c]
        push edx
        call _visit
        add esp, 8
.Lturn:
        jmp .Lagain
.Lfinish:
        cmp dword ptr [ebp-4], 0
        je .Ldone
        mov eax, dword ptr [ebp-4]
        push eax
        call dword ptr [__imp__FindClose@4]
.Ldone:
        mov esp, ebp
        pop ebp
        ret
_start:
        push 2
        .byte 0x68
        .long _root
        call _walk
        add esp, 8
        mov eax, dword ptr [_found]
        ret
        .data
_found: .long 0
        .section .rdata,"dr"
_bs:    .asciz "\\"
_stars: .asciz "*.*"
_root:  .asciz "C:\\"
