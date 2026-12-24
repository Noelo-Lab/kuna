; Clean-room repro: a GCC frame that calls an undeclared C runtime import and
; an image function whose declaration states a pop its code contradicts.
;
;   void emit(struct state *st)           (0x401000)
;   {
;       wchar_t wc; mbstate_t mb = {0};
;       char buf[8];
;       if (st->len == -3) {
;           st->len = conv(&wc, *(char **)localeconv(), 16, &mb);
;           st->wc = wc;
;       }
;       buf[0] = st->wc;
;       mix(st->wc, st);
;       puts(buf);
;   }
;
; localeconv and puts come from msvcrt.dll. conv (0x401080) is __cdecl and
; returns with a plain ret; the stage test declares it as mbrtowc, whose
; declaration names no convention, so it is laid out under the default
; __stdcall and states a 20-byte pop. mix (0x4010a0) calls an import of
; x.dll whose pop is unknown, so its own pop cannot be read off its code.
;
; Build: nasm -f bin -I . -o popmix_gcc_pe_i386.exe popmix_gcc_pe_i386.asm

%define IMAGE_DLL 0
%include "pe32_data.inc"

section .text

emit:                                   ; 0x401000
    push ebp
    mov ebp, esp
    push ebx
    sub esp, 0x34
    mov ebx, [ebp+0x8]
    cmp dword [ebx+0x10], -3
    jne .have
    mov dword [ebp-0x10], 0
    mov dword [ebp-0xc], 0
    call localeconv
    lea edx, [ebp-0x10]
    mov [esp+0xc], edx
    mov dword [esp+0x8], 0x10
    mov eax, [eax]
    mov [esp+0x4], eax
    lea eax, [ebp-0x12]
    mov [esp], eax
    call conv
    mov [ebx+0x10], eax
    movzx eax, word [ebp-0x12]
    mov [ebx+0x14], ax
.have:
    movzx eax, word [ebx+0x14]
    mov [esp+0x20], al
    mov byte [esp+0x21], 0
    mov [esp+0x4], ebx
    mov [esp], eax
    call mix
    lea eax, [esp+0x20]
    mov [esp], eax
    call puts
    add esp, 0x34
    pop ebx
    pop ebp
    ret

    align 16, db 0xcc
conv:                                   ; 0x401080, __cdecl
    mov eax, [esp+0x4]
    mov ecx, [esp+0x8]
    movzx ecx, byte [ecx]
    mov [eax], cx
    mov eax, 1
    ret

    align 16, db 0xcc
mix:                                    ; 0x4010a0
    push dword [esp+0x4]
    call [__imp_xmix]
    ret

    align 16, db 0xcc
localeconv:
    jmp [__imp_localeconv]
    align 8, db 0x90
puts:
    jmp [__imp_puts]
    align 8, db 0x90

entry:
    push 0
    call emit
    add esp, 4
    ret

section .rdata
    align 4, db 0
import_dir:
    dd RVA(ilt_crt), 0, 0, RVA(dll_crt), RVA(iat_crt)
    dd RVA(ilt_x), 0, 0, RVA(dll_x), RVA(iat_x)
    times 5 dd 0
import_dir_end:
iat:
iat_crt:
__imp_localeconv: dd RVA(hn_localeconv)
__imp_puts: dd RVA(hn_puts)
    dd 0
iat_x:
__imp_xmix: dd RVA(hn_xmix)
    dd 0
iat_end:
ilt_crt: dd RVA(hn_localeconv), RVA(hn_puts), 0
ilt_x: dd RVA(hn_xmix), 0
hn_localeconv: dw 0
    db 'localeconv', 0
    align 2, db 0
hn_puts: dw 0
    db 'puts', 0
    align 2, db 0
hn_xmix: dw 0
    db 'xmix', 0
    align 2, db 0
dll_crt: db 'msvcrt.dll', 0
dll_x: db 'x.dll', 0

section .data
    dd 0

%include "pe32_data_end.inc"
