; Clean-room repro: the startup of a MinGW-w64 program built against the UCRT, whose
; `__p___initenv` is linked in, so that no import names it.
;
;   entry          0x140001000  calls
;   common_main    0x140001020  which stores `envp` where `p_initenv` points, calls
;                               `main(argc, argv, envp)` with the three globals the
;                               runtime filled in, and hands what it returns to
;                               `exit_program`.
;   user_main      0x140001090  `return argc < 2 ? 0 : length(argv[1]);`
;
; A minimal PE32+ image writer is inlined; the sections close with
; pe32_data_end.inc.
;
; -DREFPTR=1 reaches ExitProcess through a pointer to its import slot, as MinGW's
; `.refptr` does, after clearing the register the status came in, as the UCRT's
; `common_exit` does; user_main is at 0x1400010a0.
;
; -DWRAPPED=1 is a program behind a protector: the entry point is code of the
; protector's own and `common_main` MSVC's, which calls
; `main(*p_argc(), *p_argv(), environment())`; user_main is at 0x1400010c0.
;
; Build: nasm -f bin -I . -o startupmain_pe_x86_64.exe startupmain_pe_x86_64.asm
;        nasm -f bin -I . -DREFPTR=1 -o startupmain_refptr_pe_x86_64.exe startupmain_pe_x86_64.asm
;        nasm -f bin -I . -DWRAPPED=1 -o startupmain_wrapped_pe_x86_64.exe startupmain_pe_x86_64.asm

bits 64

%ifndef REFPTR
%define REFPTR 0
%endif
%ifndef WRAPPED
%define WRAPPED 0
%endif

%define IMAGEBASE 0x140000000
%define RVA(x) ((x) - IMAGEBASE)

section hdr start=0 vstart=IMAGEBASE
mz:
    dw 'MZ'
    times 0x3a db 0
    dd RVA(pe)

pe:
    db 'PE', 0, 0
    dw 0x8664                          ; Machine: AMD64
    dw 3                               ; NumberOfSections
    dd 0                               ; TimeDateStamp
    dd 0, 0                            ; symbol table
    dw opt_end - opt                   ; SizeOfOptionalHeader
    dw 0x0022                          ; EXECUTABLE | LARGE_ADDRESS_AWARE

opt:
    dw 0x020b                          ; PE32+
    db 2, 0                            ; linker version
    dd text_vsize                      ; SizeOfCode
    dd rdata_vsize + data_vsize        ; SizeOfInitializedData
    dd 0                               ; SizeOfUninitializedData
    dd RVA(entry)                      ; AddressOfEntryPoint
    dd RVA(text_start)                 ; BaseOfCode
    dq IMAGEBASE
    dd 0x1000                          ; SectionAlignment
    dd 0x200                           ; FileAlignment
    dw 4, 0, 0, 0                      ; OS / image version
    dw 5, 2                            ; subsystem version
    dd 0                               ; Win32VersionValue
    dd RVA(image_end)                  ; SizeOfImage
    dd 0x200                           ; SizeOfHeaders
    dd 0                               ; CheckSum
    dw 3                               ; Subsystem: Windows CUI
    dw 0x8160                          ; DllCharacteristics
    dq 0x100000, 0x1000, 0x100000, 0x1000
    dd 0                               ; LoaderFlags
    dd 16                              ; NumberOfRvaAndSizes
    dd 0, 0                                        ; export
    dd RVA(import_dir), import_dir_end - import_dir ; import
    times 10 dd 0, 0
    dd RVA(iat), iat_end - iat                     ; IAT
    times 3 dd 0, 0
opt_end:

    db '.text', 0, 0, 0
    dd text_vsize, RVA(text_start)
    dd text_rawsize, section..text.start
    dd 0, 0, 0
    dd 0x60000020                      ; CODE | EXECUTE | READ

    db '.rdata', 0, 0
    dd rdata_vsize, RVA(rdata_start)
    dd rdata_rawsize, section..rdata.start
    dd 0, 0, 0
    dd 0x40000040                      ; INITIALIZED_DATA | READ

    db '.data', 0, 0, 0
    dd data_vsize, RVA(data_start)
    dd data_rawsize, section..data.start
    dd 0, 0, 0
    dd 0xc0000040                      ; INITIALIZED_DATA | READ | WRITE

    times 0x200 - ($ - $$) db 0

section .text follows=hdr align=0x200 vstart=IMAGEBASE+0x1000
text_start:

section .rdata follows=.text align=0x200 vfollows=.text valign=0x1000
rdata_start:

section .data follows=.rdata align=0x200 vfollows=.rdata valign=0x1000
data_start:

section .text

entry:                                  ; 0x140001000
%if WRAPPED
    mov rax, [rel unpacked]
    jmp rax

    align 16, db 0x90
%endif
    sub rsp, 0x28
    mov dword [rel app_type], 0
    call common_main
    nop
    add rsp, 0x28
    ret

    align 16, db 0x90
common_main:                            ; 0x140001020
    push rbx
    sub rsp, 0x20
%if WRAPPED
    call environment
    mov rdi, rax
    call p_argv
    mov rbx, [rax]
    call p_argc
    mov r8, rdi
    mov rdx, rbx
    mov ecx, [rax]
%else
    call p_initenv
    mov r8, [rel envp]
    mov ecx, [rel argc]
    mov [rax], r8
    mov rdx, [rel argv]
%endif
    call user_main
    mov ebx, eax
    cmp dword [rel managed], 0
    jne .managed
    mov ecx, eax
    call exit_program
    int3
.managed:
    mov eax, ebx
    add rsp, 0x20
    pop rbx
    ret

    align 16, db 0x90
%if WRAPPED
environment:
    mov rax, [rel envp]
    ret

    align 16, db 0x90
p_argv:
    lea rax, [rel argv]
    ret

    align 16, db 0x90
p_argc:
    lea rax, [rel argc]
    ret
%else
p_initenv:
    lea rax, [rel initenv]
    ret
%endif

    align 16, db 0x90
exit_program:
    sub rsp, 0x28
%if REFPTR
    mov edx, ecx
    xor ecx, ecx
    mov ecx, edx
    mov rax, [rel refptr]
    call [rax]
%else
    call [rel imp_ExitProcess]
%endif
    int3

    align 16, db 0x90
user_main:
    sub rsp, 0x28
    xor eax, eax
    cmp ecx, 2
    jl .out
    mov rcx, [rdx+8]
    call length
.out:
    add rsp, 0x28
    ret

    align 16, db 0x90
length:
    xor eax, eax
.next:
    cmp byte [rcx+rax], 0
    je .end
    inc rax
    jmp .next
.end:
    ret

section .rdata
import_dir:
    dd RVA(ilt), 0, 0, RVA(dll_kernel32), RVA(iat)
    times 5 dd 0
import_dir_end:
    align 8, db 0
iat:
imp_ExitProcess: dq RVA(hn_exitprocess)
    dq 0
iat_end:
ilt: dq RVA(hn_exitprocess), 0
hn_exitprocess: dw 0
    db 'ExitProcess', 0
    align 2, db 0
dll_kernel32: db 'KERNEL32.dll', 0
%if REFPTR
    align 8, db 0
refptr: dq imp_ExitProcess
%endif

section .data
argc:     dd 0
managed:  dd 0
argv:     dq 0
envp:     dq 0
initenv:  dq 0
app_type: dd 0
%if WRAPPED
unpacked: dq 0
%endif

%include "pe32_data_end.inc"
