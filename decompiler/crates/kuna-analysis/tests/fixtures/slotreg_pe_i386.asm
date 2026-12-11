; Clean-room repro: imports called through a register loaded from their IAT
; slot, the shape MSVC /O2 gives an import a function calls more than once
; (kuna_slotdeindirect).
;
;   prot(p)          0x401000  `mov esi,[__imp_VirtualProtect]`, then two
;                              `call esi`, each after its four pushes;
;                              returns the second call's BOOL.
;   close_all(h, n)  0x401040  loads CloseHandle into EDI once and calls it
;                              in a loop.
;   free_two(a, b)   0x401070  msvcrt's `__cdecl` free through ESI twice, with
;                              one `add esp,8` cleaning up both calls.
;   note_two(a)      0x401090  Note from note.dll, which no table declares,
;                              through ESI twice.
;   short_push       0x4010b0  pushes two of VirtualProtect's four arguments
;                              and calls it through ESI, so its declaration
;                              is not the call's.
;   start            0x4010d0  calls each of them.
;
; Build: nasm -f bin -I . -o slotreg_pe_i386.exe slotreg_pe_i386.asm

%define IMAGE_DLL 0
%include "pe32_data.inc"

section .text

prot:                                   ; 0x401000
    push ebp
    mov ebp, esp
    sub esp, 4
    push esi
    push edi
    mov edi, [ebp+8]
    mov esi, [__imp_VirtualProtect]
    lea eax, [ebp-4]
    push eax
    push 0x40
    push 0x2000
    push edi
    call esi
    mov byte [edi], 1
    mov byte [edi+1], 2
    lea eax, [ebp-4]
    push eax
    push dword [ebp-4]
    push 0x2000
    push edi
    call esi
    pop edi
    pop esi
    mov esp, ebp
    pop ebp
    ret
    align 16, db 0xcc

close_all:                              ; 0x401040
    push ebx
    push esi
    push edi
    mov esi, [esp+16]
    mov ebx, [esp+20]
    mov edi, [__imp_CloseHandle]
    test ebx, ebx
    jle .done
.next:
    push dword [esi]
    call edi
    add esi, 4
    dec ebx
    jnz .next
.done:
    pop edi
    pop esi
    pop ebx
    ret
    align 16, db 0xcc

free_two:                               ; 0x401070
    push esi
    mov esi, [__imp_free]
    push dword [esp+8]
    call esi
    push dword [esp+16]
    call esi
    add esp, 8
    pop esi
    ret
    align 16, db 0xcc

note_two:                               ; 0x401090
    push esi
    mov esi, [__imp_Note]
    push dword [esp+8]
    call esi
    push 7
    call esi
    pop esi
    ret
    align 16, db 0xcc

short_push:                             ; 0x4010b0
    push esi
    mov esi, [__imp_VirtualProtect]
    push 4
    push 0x1000
    call esi
    pop esi
    ret
    align 16, db 0xcc

entry:                                  ; 0x4010d0
    push buf
    call prot
    add esp, 4
    push 2
    push handles
    call close_all
    add esp, 8
    push handles
    push buf
    call free_two
    add esp, 8
    push buf
    call note_two
    add esp, 4
    call short_push
    ret

section .rdata
import_dir:
    dd RVA(ilt_kernel32), 0, 0, RVA(dll_kernel32), RVA(iat_kernel32)
    dd RVA(ilt_msvcrt), 0, 0, RVA(dll_msvcrt), RVA(iat_msvcrt)
    dd RVA(ilt_note), 0, 0, RVA(dll_note), RVA(iat_note)
    times 5 dd 0
import_dir_end:
iat:
iat_kernel32:
__imp_VirtualProtect: dd RVA(hn_virtualprotect)
__imp_CloseHandle:    dd RVA(hn_closehandle)
    dd 0
iat_msvcrt:
__imp_free:           dd RVA(hn_free)
    dd 0
iat_note:
__imp_Note:           dd RVA(hn_note)
    dd 0
iat_end:
ilt_kernel32: dd RVA(hn_virtualprotect), RVA(hn_closehandle), 0
ilt_msvcrt: dd RVA(hn_free), 0
ilt_note: dd RVA(hn_note), 0
hn_virtualprotect: dw 0
    db 'VirtualProtect', 0
    align 2, db 0
hn_closehandle: dw 0
    db 'CloseHandle', 0
    align 2, db 0
hn_free: dw 0
    db 'free', 0
    align 2, db 0
hn_note: dw 0
    db 'Note', 0
    align 2, db 0
dll_kernel32: db 'KERNEL32.dll', 0
dll_msvcrt: db 'msvcrt.dll', 0
dll_note: db 'note.dll', 0

section .data
buf: times 0x20 db 0
handles: dd 0, 0

%include "pe32_data_end.inc"
