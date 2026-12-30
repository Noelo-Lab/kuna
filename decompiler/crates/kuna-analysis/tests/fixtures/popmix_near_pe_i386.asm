; Clean-room repro: near misses of the __cdecl binding of C runtime imports.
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
;   void *fls(void)                       (0x4010b0)
;   {
;       char buf[28];
;       void *v = __fls_getvalue(7);
;       puts(buf);
;       return v;
;   }
;
;   void *member(void)                    (0x4010e0)
;   {
;       char buf[28];
;       void *v = obj.member(5);          // msvcp60.dll, by ordinal 100
;       puts(buf);
;       return v;
;   }
;
; emit is popmix_gcc_pe_i386.asm's, except that it calls localeconv through
; EAX loaded from the import's slot, as gcc -O0 calls a dllimport function.
; conv (0x401080) is __cdecl and returns with a plain ret; the stage test
; declares it as mbrtowc, which states a 20-byte pop. mix (0x4010a0) calls
; an import of x.dll whose pop is unknown. localeconv and puts come from
; msvcrt.dll. fls addresses its frame from ESP and calls msvcr90.dll's
; ___fls_getvalue@4, which pops its argument (ret 4). member does the same
; with a __thiscall member msvcp60.dll exports by ordinal 100 (ret 4).
;
; Build: nasm -f bin -I . -o popmix_near_pe_i386.exe popmix_near_pe_i386.asm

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
    mov eax, [__imp_localeconv]
    call eax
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
fls:                                    ; 0x4010b0
    sub esp, 0x20
    push esi
    push 7
    call [__imp_fls_getvalue]
    mov esi, eax
    lea eax, [esp+0x8]
    push eax
    call [__imp_puts]
    add esp, 4
    mov eax, esi
    pop esi
    add esp, 0x20
    ret

    align 16, db 0xcc
member:                                 ; 0x4010e0
    sub esp, 0x20
    push esi
    lea ecx, [esp+0x14]
    push 5
    call [__imp_member]
    mov esi, eax
    lea eax, [esp+0x8]
    push eax
    call [__imp_puts]
    add esp, 4
    mov eax, esi
    pop esi
    add esp, 0x20
    ret

    align 16, db 0xcc
puts:
    jmp [__imp_puts]
    align 8, db 0x90

entry:
    push 0
    call emit
    add esp, 4
    call fls
    call member
    ret

section .rdata
    align 4, db 0
import_dir:
    dd RVA(ilt_crt), 0, 0, RVA(dll_crt), RVA(iat_crt)
    dd RVA(ilt_r90), 0, 0, RVA(dll_r90), RVA(iat_r90)
    dd RVA(ilt_x), 0, 0, RVA(dll_x), RVA(iat_x)
    dd RVA(ilt_p60), 0, 0, RVA(dll_p60), RVA(iat_p60)
    times 5 dd 0
import_dir_end:
iat:
iat_crt:
__imp_localeconv: dd RVA(hn_localeconv)
__imp_puts: dd RVA(hn_puts)
    dd 0
iat_r90:
__imp_fls_getvalue: dd RVA(hn_fls_getvalue)
    dd 0
iat_x:
__imp_xmix: dd RVA(hn_xmix)
    dd 0
iat_p60:
__imp_member: dd 0x80000064
    dd 0
iat_end:
ilt_crt: dd RVA(hn_localeconv), RVA(hn_puts), 0
ilt_r90: dd RVA(hn_fls_getvalue), 0
ilt_x: dd RVA(hn_xmix), 0
ilt_p60: dd 0x80000064, 0
hn_localeconv: dw 0
    db 'localeconv', 0
    align 2, db 0
hn_puts: dw 0
    db 'puts', 0
    align 2, db 0
hn_fls_getvalue: dw 0
    db '___fls_getvalue@4', 0
    align 2, db 0
hn_xmix: dw 0
    db 'xmix', 0
    align 2, db 0
dll_crt: db 'msvcrt.dll', 0
dll_r90: db 'msvcr90.dll', 0
dll_x: db 'x.dll', 0
dll_p60: db 'msvcp60.dll', 0

section .data
    dd 0

%include "pe32_data_end.inc"
