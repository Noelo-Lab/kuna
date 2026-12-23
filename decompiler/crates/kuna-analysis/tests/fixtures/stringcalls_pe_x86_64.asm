; String and memory routines expanded inline, in the instruction shapes MSVC
; gives them (kuna `stringcalls`), with the Windows x64 calling convention.
; Each function is exported; what it computes is stated beside it and checked by
; kuna-cli's stringcalls_round_trip.rs.
;
; Build: nasm -f bin -o stringcalls_pe_x86_64.exe stringcalls_pe_x86_64.asm

bits 64
default rel

%define IMAGEBASE 0x140000000
%define RVA(x) ((x) - IMAGEBASE)

section hdr start=0 vstart=IMAGEBASE
    dw 'MZ'
    times 0x3a db 0
    dd RVA(pe)
pe: db 'PE', 0, 0
    dw 0x8664, 2                       ; AMD64, two sections
    dd 0, 0, 0
    dw opt_end - opt, 0x0022
opt:
    dw 0x020b                          ; PE32+
    db 14, 0
    dd 0x1000, 0x1000, 0, RVA(text_len), RVA(text_start)
    dq IMAGEBASE
    dd 0x1000, 0x200
    dw 6, 0, 0, 0, 6, 0
    dd 0, 0x3000, 0x200, 0
    dw 3, 0x8160
    dq 0x100000, 0x1000, 0x100000, 0x1000
    dd 0, 16
    dd RVA(exports), exports_end - exports
    times 15 dq 0
opt_end:
    db '.text', 0, 0, 0
    dd 0x1000, RVA(text_start), 0x600, 0x200, 0, 0, 0, 0x60000020
    db '.rdata', 0, 0
    dd 0x1000, RVA(rdata_start), 0x400, 0x800, 0, 0, 0, 0x40000040
    times 0x200 - ($ - $$) db 0

section .text start=0x200 vstart=0x140001000
text_start:

; strlen(s)
text_len:
    or   r8, -1
.l: inc  r8
    cmp  byte [rcx+r8], 0
    jne  .l
    mov  rax, r8
    ret

; strlen(s), by the distance between two pointers
    align 16
text_span:
    mov  rax, rcx
    lea  rdx, [rax+1]
.l: mov  r8b, [rax]
    inc  rax
    test r8b, r8b
    jne  .l
    sub  rax, rdx
    ret

; wcslen(s)
    align 16
wide_len:
    or   r8, -1
.l: inc  r8
    cmp  word [rcx+r8*2], 0
    jne  .l
    mov  rax, r8
    ret

; strlen(s) == 4
    align 16
is_four:
    push rdi
    mov  rdi, rcx
    or   rcx, -1
    xor  eax, eax
    repne scasb
    not  rcx
    dec  rcx
    cmp  rcx, 4
    sete al
    movzx eax, al
    pop  rdi
    ret

; strcmp(a, b), two characters a round
    align 16
order:
.l: mov  r8b, [rcx]
    cmp  r8b, [rdx]
    jne  .ne
    test r8b, r8b
    je   .eq
    mov  r8b, [rcx+1]
    cmp  r8b, [rdx+1]
    jne  .ne
    add  rcx, 2
    add  rdx, 2
    test r8b, r8b
    jne  .l
.eq:
    xor  eax, eax
    ret
.ne:
    sbb  eax, eax
    or   eax, 1
    ret

; strcmp(a, b) == 0 || strcmp(a, c) == 0, one character a round
    align 16
either:
    mov  r9, rcx
    sub  rdx, rcx
.l: mov  al, [rcx]
    cmp  al, [rcx+rdx]
    jne  .ne
    inc  rcx
    test al, al
    jne  .l
    xor  eax, eax
    jmp  .t
.ne:
    sbb  eax, eax
    sbb  eax, -1
.t: test eax, eax
    je   .yes
.m: mov  al, [r9]
    cmp  al, [r8]
    jne  .nf
    inc  r9
    inc  r8
    test al, al
    jne  .m
.yes:
    mov  eax, 1
    ret
.nf:
    xor  eax, eax
    ret

; strcmp(a, b) < 0
    align 16
below:
.l: mov  al, [rcx]
    cmp  al, [rdx]
    jne  .ne
    inc  rcx
    inc  rdx
    test al, al
    jne  .l
    xor  eax, eax
    ret
.ne:
    sbb  eax, eax
    and  eax, 1
    ret

; *out = the difference of the first two characters that differ: no strcmp
    align 16
difference:
.l: movzx eax, byte [rcx]
    movzx r9d, byte [rdx]
    sub  eax, r9d
    jne  .t
    inc  rcx
    inc  rdx
    test r9d, r9d
    jne  .l
.t: mov  [r8], eax
    ret

; *out = how many characters are the same: no strcmp
    align 16
same_count:
    xor  eax, eax
.l: mov  r9b, [rcx+rax]
    cmp  r9b, [rdx+rax]
    jne  .t
    inc  eax
    test r9b, r9b
    jne  .l
.t: mov  [r8], eax
    ret

; strcpy(d, s)
    align 16
assign:
    mov  r8, rcx
    sub  r8, rdx
.l: mov  al, [rdx]
    mov  [rdx+r8], al
    inc  rdx
    test al, al
    jne  .l
    ret

; strcpy(d, s), and the end of the copy
    align 16
assign_end:
.l: mov  al, [rdx]
    mov  [rcx], al
    inc  rdx
    inc  rcx
    test al, al
    jne  .l
    lea  rax, [rcx-1]
    ret

; wcscpy(d, s)
    align 16
assign_wide:
.l: movzx eax, word [rdx]
    mov  [rcx], ax
    add  rdx, 2
    add  rcx, 2
    test ax, ax
    jne  .l
    ret

; drops the first character of s: the copy overlaps what it reads, no strcpy
    align 16
drop_first:
.l: mov  al, [rcx+1]
    mov  [rcx], al
    inc  rcx
    test al, al
    jne  .l
    ret

; char t[64]; strcpy(t, s); return hash(t);
    align 16
local_assign:
    sub  rsp, 0x68
    lea  r8, [rsp+0x20]
    sub  r8, rcx
.l: mov  al, [rcx]
    mov  [rcx+r8], al
    inc  rcx
    test al, al
    jne  .l
    lea  rcx, [rsp+0x20]
    call hash
    add  rsp, 0x68
    ret

%macro string_length 0                 ; rcx = strlen(rdi) + 1, rdi past it
    or   rcx, -1
    xor  eax, eax
    repne scasb
    not  rcx
%endmacro
%macro copy_bytes 0                    ; memcpy(rdi, rsi, rdx)
    mov  rcx, rdx
    shr  rcx, 2
    rep  movsd
    mov  rcx, rdx
    and  ecx, 3
    rep  movsb
%endmacro

; strcpy(d, s)
    align 16
assign_words:
    push rdi
    push rsi
    mov  r8, rcx
    mov  rdi, rdx
    string_length
    sub  rdi, rcx
    mov  rsi, rdi
    mov  rdx, rcx
    mov  rdi, r8
    copy_bytes
    pop  rsi
    pop  rdi
    ret

; strcat(d, s)
    align 16
append:
    push rdi
    push rsi
    mov  r8, rcx
    mov  rdi, rdx
    string_length
    sub  rdi, rcx
    mov  rsi, rdi
    mov  rdx, rcx
    mov  rdi, r8
    or   rcx, -1
    repne scasb
    dec  rdi
    copy_bytes
    pop  rsi
    pop  rdi
    ret

; char t[128]; strcpy(t, a); strcat(t, b); *out = hash(t);
    align 16
local_join:
    mov  [rsp+0x18], r8
    push rdi
    push rsi
    sub  rsp, 0xa8
    mov  r8, rdx
    mov  rdi, rcx
    string_length
    sub  rdi, rcx
    mov  rsi, rdi
    mov  rdx, rcx
    lea  rdi, [rsp+0x20]
    copy_bytes
    mov  rdi, r8
    string_length
    sub  rdi, rcx
    mov  rsi, rdi
    mov  rdx, rcx
    lea  rdi, [rsp+0x20]
    or   rcx, -1
    repne scasb
    dec  rdi
    copy_bytes
    lea  rcx, [rsp+0x20]
    call hash
    mov  rcx, [rsp+0xd0]
    mov  [rcx], eax
    add  rsp, 0xa8
    pop  rsi
    pop  rdi
    ret

; char t[64]; strcpy(t, a); strcat(t, "\kern.dll"); *out = hash(t);
    align 16
local_suffix:
    mov  [rsp+0x10], rdx
    sub  rsp, 0x68
    lea  rax, [rsp+0x20]
    sub  rax, rcx
.c: mov  dl, [rcx]
    mov  [rax+rcx], dl
    inc  rcx
    test dl, dl
    jne  .c
    lea  rax, [rsp+0x1f]
.l: mov  cl, [rax+1]
    lea  rax, [rax+1]
    test cl, cl
    jne  .l
    mov  ecx, [rel suffix]
    mov  edx, [rel suffix+4]
    mov  [rax], ecx
    mov  cx, [rel suffix+8]
    mov  [rax+4], edx
    mov  [rax+8], cx
    lea  rcx, [rsp+0x20]
    call hash
    mov  rcx, [rsp+0x78]
    mov  [rcx], eax
    add  rsp, 0x68
    ret

; char s[48], t[48]; strcpy(s, a); strcpy(t, s); *out = hash(t);
    align 16
local_up:
    mov  [rsp+0x10], rdx
    sub  rsp, 0x88
    lea  rax, [rsp+0x20]
    sub  rax, rcx
.c: mov  dl, [rcx]
    mov  [rax+rcx], dl
    inc  rcx
    test dl, dl
    jne  .c
    xor  eax, eax
.l: mov  cl, [rsp+rax+0x20]
    mov  [rsp+rax+0x50], cl
    inc  rax
    test cl, cl
    jne  .l
    lea  rcx, [rsp+0x50]
    call hash
    mov  rcx, [rsp+0x98]
    mov  [rcx], eax
    add  rsp, 0x88
    ret

; the same with the copy going down: the second array is the lower
    align 16
local_down:
    mov  [rsp+0x10], rdx
    sub  rsp, 0x88
    lea  rax, [rsp+0x58]
    sub  rax, rcx
.c: mov  dl, [rcx]
    mov  [rax+rcx], dl
    inc  rcx
    test dl, dl
    jne  .c
    xor  eax, eax
.l: mov  cl, [rsp+rax+0x58]
    mov  [rsp+rax+0x20], cl
    inc  rax
    test cl, cl
    jne  .l
    lea  rcx, [rsp+0x20]
    call hash
    mov  rcx, [rsp+0x98]
    mov  [rcx], eax
    add  rsp, 0x88
    ret

; memcpy(d, s, n)
    align 16
copy_block:
    push rdi
    push rsi
    mov  rdi, rcx
    mov  rsi, rdx
    mov  rdx, r8
    copy_bytes
    pop  rsi
    pop  rdi
    ret

; memset(d, 0, n)
    align 16
clear_block:
    push rdi
    mov  rdi, rcx
    mov  rcx, rdx
    xor  eax, eax
    shr  rcx, 2
    rep  stosd
    mov  rcx, rdx
    and  ecx, 3
    rep  stosb
    pop  rdi
    ret

; strcpy(d, "NOTEPAD.EXE")
    align 16
set_name:
    push rdi
    push rsi
    mov  rdi, rcx
    lea  rsi, [name]
    mov  ecx, 3
    rep  movsd
    pop  rsi
    pop  rdi
    ret

; strcmp(s, "-x") == 0
    align 16
is_option:
    push rdi
    push rsi
    mov  rsi, rcx
    lea  rdi, [option]
    mov  ecx, 3
    xor  eax, eax
    repe cmpsb
    sete al
    pop  rsi
    pop  rdi
    ret

; memcmp(a, b, 16) == 0
    align 16
same_block:
    push rdi
    push rsi
    mov  rsi, rcx
    mov  rdi, rdx
    mov  ecx, 4
    xor  eax, eax
    repe cmpsd
    sete al
    pop  rsi
    pop  rdi
    ret

; h = 7; while (*s) h = h * 31 + *s++; return h;
    align 16
hash:
    mov  eax, 7
.l: movzx edx, byte [rcx]
    test edx, edx
    je   .t
    imul eax, eax, 31
    add  eax, edx
    inc  rcx
    jmp  .l
.t: ret
    times 0x600 - ($ - $$) db 0xcc

section .rdata start=0x800 vstart=0x140002000
rdata_start:
name:   db 'NOTEPAD.EXE', 0
option: db '-x', 0
suffix: db '\kern.dll', 0

%define FUNCTIONS append, assign, assign_end, assign_wide, assign_words, below, clear_block, \
    copy_block, difference, drop_first, either, hash, is_four, is_option, local_assign, local_down, \
    local_join, local_suffix, local_up, order, same_block, same_count, set_name, text_len, text_span, \
    wide_len
    align 8
exports:
    dd 0, 0, 0, RVA(dll), 1, COUNT, COUNT, RVA(functions), RVA(names), RVA(ordinals)
%macro addresses 1-*
  %rep %0
    dd RVA(%1)
    %rotate 1
  %endrep
%endmacro
%macro pointers 1-*
  %rep %0
    dd RVA(s_%1)
    %rotate 1
  %endrep
%endmacro
%macro strings 1-*
  %rep %0
    %defstr text %1
s_%1: db text, 0
    %rotate 1
  %endrep
%endmacro
%macro numbers 1-*
  %assign n 0
  %rep %0
    dw n
    %assign n n+1
    %rotate 1
  %endrep
COUNT equ n
%endmacro
functions: addresses FUNCTIONS
names:     pointers FUNCTIONS
ordinals:  numbers FUNCTIONS
dll:       db 'stringcalls.exe', 0
           strings FUNCTIONS
exports_end:
    times 0x400 - ($ - $$) db 0
