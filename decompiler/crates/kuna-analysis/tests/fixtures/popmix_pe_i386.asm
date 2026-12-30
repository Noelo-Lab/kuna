; Clean-room repro: undeclared C runtime imports beside a declared __stdcall
; import, in a function whose other pops the stack solver only guesses.
;
;   void pick(void)                       (0x401000)
;   {
;       DWORD size = 0x100;
;       HKEY key;
;       char name[0x120], path[0x40];
;       srand(GetTickCount());
;       memset(path, 0, sizeof path);
;       for (i = 0; text[i]; i++)
;           path[i] = unrot(text[i]);
;       if (RegOpenKeyExA(HKEY_CURRENT_USER, path, 0, KEY_QUERY_VALUE, &key))
;           return;
;       if (RegQueryValueExA(key, "Dir", NULL, NULL, name, &size))
;           return;
;       RegCloseKey(key);
;       if (name[strlen(name) - 1] != '\\')
;           strcat(name, "\\");
;       n = strlen(name);
;       name[n] = 'a' + (rand() & 0xf);
;       name[n + 1] = 'a' + (rand() & 0xf);
;       puts(name);
;   }
;
; srand, rand, memset, strcat and puts come from msvcr80.dll, which no table
; declares by those names here but whose exports are all __cdecl; rand is
; called through EBX, as MSVC calls an import it uses twice. unrot
; (0x4010d0) takes its character in EBX and calls an import of x.dll whose
; pop is unknown, so its own pop cannot be read off its code. The two
; inline strlen loops take the length as a pointer difference after
; RegCloseKey, whose declared pop is folded in before the stack solve.
;
; Build: nasm -f bin -I . -o popmix_pe_i386.exe popmix_pe_i386.asm

%define IMAGE_DLL 0
%include "pe32_data.inc"

section .text

pick:                                   ; 0x401000
    sub esp, 0x16c
    push ebx
    push ebp
    push esi
    mov dword [esp+0xc], 0x100
    call [__imp_GetTickCount]
    push eax
    call [__imp_srand]
    push 0x40
    lea eax, [esp+0x13c]
    push 0
    push eax
    call [__imp_memset]
    add esp, 0x10
    xor esi, esi
.fill:
    movsx ebx, byte [esi+text]
    call unrot
    mov [esp+esi+0x134], al
    inc esi
    cmp byte [esi+text], 0
    jnz .fill
    lea eax, [esp+0x10]
    push eax
    push 1
    push 0
    lea ecx, [esp+0x140]
    push ecx
    push 0x80000001
    call [__imp_RegOpenKeyExA]
    test eax, eax
    jnz .out
    lea edx, [esp+0xc]
    push edx
    mov edx, [esp+0x14]
    lea eax, [esp+0x18]
    push eax
    push 0
    push 0
    push valname
    push edx
    call [__imp_RegQueryValueExA]
    test eax, eax
    jnz .out
    mov eax, [esp+0x10]
    push eax
    call [__imp_RegCloseKey]
    lea eax, [esp+0x14]
    lea edx, [eax+0x1]
.len1:
    mov cl, [eax]
    add eax, 0x1
    test cl, cl
    jnz .len1
    sub eax, edx
    cmp byte [esp+eax+0x13], 0x5c
    je .sep
    push sep
    lea ecx, [esp+0x18]
    push ecx
    call [__imp_strcat]
    add esp, 0x8
.sep:
    lea eax, [esp+0x14]
    lea edx, [eax+0x1]
.len2:
    mov cl, [eax]
    add eax, 0x1
    test cl, cl
    jnz .len2
    push edi
    mov ebx, [__imp_rand]
    sub eax, edx
    mov esi, eax
    call ebx
    and eax, 0xf
    add al, 0x61
    mov [esp+esi+0x18], al
    call ebx
    and eax, 0xf
    add al, 0x61
    mov [esp+esi+0x19], al
    lea ecx, [esp+0x18]
    push ecx
    call [__imp_puts]
    add esp, 0x4
    pop edi
.out:
    pop esi
    pop ebp
    pop ebx
    add esp, 0x16c
    ret

    align 16, db 0xcc
unrot:                                  ; character in EBX
    push ebx
    call [__imp_xmix]
    ret

    align 16, db 0xcc
entry:
    call pick
    ret

section .rdata
    align 4, db 0
import_dir:
    dd RVA(ilt_k32), 0, 0, RVA(dll_k32), RVA(iat_k32)
    dd RVA(ilt_adv), 0, 0, RVA(dll_adv), RVA(iat_adv)
    dd RVA(ilt_crt), 0, 0, RVA(dll_crt), RVA(iat_crt)
    dd RVA(ilt_x), 0, 0, RVA(dll_x), RVA(iat_x)
    times 5 dd 0
import_dir_end:
iat:
iat_k32:
__imp_GetTickCount: dd RVA(hn_gettickcount)
    dd 0
iat_adv:
__imp_RegOpenKeyExA: dd RVA(hn_regopenkeyexa)
__imp_RegQueryValueExA: dd RVA(hn_regqueryvalueexa)
__imp_RegCloseKey: dd RVA(hn_regclosekey)
    dd 0
iat_crt:
__imp_srand: dd RVA(hn_srand)
__imp_rand: dd RVA(hn_rand)
__imp_memset: dd RVA(hn_memset)
__imp_strcat: dd RVA(hn_strcat)
__imp_puts: dd RVA(hn_puts)
    dd 0
iat_x:
__imp_xmix: dd RVA(hn_xmix)
    dd 0
iat_end:
ilt_k32: dd RVA(hn_gettickcount), 0
ilt_adv: dd RVA(hn_regopenkeyexa), RVA(hn_regqueryvalueexa), RVA(hn_regclosekey), 0
ilt_crt: dd RVA(hn_srand), RVA(hn_rand), RVA(hn_memset), RVA(hn_strcat), RVA(hn_puts), 0
ilt_x: dd RVA(hn_xmix), 0
hn_gettickcount: dw 0
    db 'GetTickCount', 0
    align 2, db 0
hn_regopenkeyexa: dw 0
    db 'RegOpenKeyExA', 0
    align 2, db 0
hn_regqueryvalueexa: dw 0
    db 'RegQueryValueExA', 0
    align 2, db 0
hn_regclosekey: dw 0
    db 'RegCloseKey', 0
    align 2, db 0
hn_srand: dw 0
    db 'srand', 0
    align 2, db 0
hn_rand: dw 0
    db 'rand', 0
    align 2, db 0
hn_memset: dw 0
    db 'memset', 0
    align 2, db 0
hn_strcat: dw 0
    db 'strcat', 0
    align 2, db 0
hn_puts: dw 0
    db 'puts', 0
    align 2, db 0
hn_xmix: dw 0
    db 'xmix', 0
    align 2, db 0
dll_k32: db 'kernel32.dll', 0
dll_adv: db 'advapi32.dll', 0
dll_crt: db 'msvcr80.dll', 0
dll_x: db 'x.dll', 0
text: db 'Fbsgjner', 0
valname: db 'Dir', 0
sep: db '\', 0

section .data
    dd 0

%include "pe32_data_end.inc"
