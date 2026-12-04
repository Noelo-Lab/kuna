; Clean-room repro: imports called through a register loaded from their IAT
; slot, the shape clang and MSVC give an import a function calls more than
; once (kuna_slotdeindirect). A minimal PE32+ image writer is inlined; the
; sections close with pe32_data_end.inc.
;
;   prot(p)            0x140001000  zig cc -O2's code for
;                                   `VirtualProtect(p,0x1000,4,&old); p[0]=1;
;                                   p[1]=2; return VirtualProtect(p,0x1000,old,&old);`:
;                                   `mov rbx,[rel __imp_VirtualProtect]`, then two
;                                   `call rbx`.
;   write_two(h, b, n) 0x140001050  WriteFile through RBX twice, its fifth
;                                   argument stored at [rsp+0x20].
;   note_two(a)        0x1400010b0  Note from note.dll, which no table
;                                   declares, through RBX twice.
;   start              0x1400010d0  calls each of them.
;
; Build: nasm -f bin -I . -o slotreg_pe_x86_64.exe slotreg_pe_x86_64.asm

bits 64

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
    db 14, 0                           ; linker version
    dd text_vsize                      ; SizeOfCode
    dd rdata_vsize + data_vsize        ; SizeOfInitializedData
    dd 0                               ; SizeOfUninitializedData
    dd RVA(entry)                      ; AddressOfEntryPoint
    dd RVA(text_start)                 ; BaseOfCode
    dq IMAGEBASE
    dd 0x1000                          ; SectionAlignment
    dd 0x200                           ; FileAlignment
    dw 6, 0, 0, 0                      ; OS / image version
    dw 6, 0                            ; subsystem version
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

prot:                                   ; 0x140001000
    push rbp
    push rsi
    push rdi
    push rbx
    sub rsp, 0x28
    lea rbp, [rsp+0x20]
    mov rsi, rcx
    mov rbx, [rel __imp_VirtualProtect]
    lea rdi, [rbp+4]
    mov edx, 0x1000
    mov r8d, 4
    mov r9, rdi
    call rbx
    mov word [rsi], 0x201
    mov r8d, [rbp+4]
    mov edx, 0x1000
    mov rcx, rsi
    mov r9, rdi
    call rbx
    nop
    add rsp, 0x28
    pop rbx
    pop rdi
    pop rsi
    pop rbp
    ret
    align 16, db 0xcc

write_two:                              ; 0x140001050
    push rsi
    push rdi
    push rbx
    push r12
    sub rsp, 0x38
    mov rsi, rcx
    mov rdi, rdx
    mov r12d, r8d
    mov rbx, [rel __imp_WriteFile]
    mov qword [rsp+0x20], 0
    lea r9, [rsp+0x30]
    mov r8d, r12d
    mov rdx, rdi
    mov rcx, rsi
    call rbx
    mov qword [rsp+0x20], 0
    lea r9, [rsp+0x30]
    mov r8d, r12d
    mov rdx, rdi
    mov rcx, rsi
    call rbx
    add rsp, 0x38
    pop r12
    pop rbx
    pop rdi
    pop rsi
    ret
    align 16, db 0xcc

note_two:                               ; 0x1400010b0
    push rbx
    sub rsp, 0x20
    mov rbx, [rel __imp_Note]
    call rbx
    mov ecx, 7
    call rbx
    add rsp, 0x20
    pop rbx
    ret
    align 16, db 0xcc

entry:                                  ; 0x1400010d0
    sub rsp, 0x28
    lea rcx, [rel buf]
    call prot
    xor ecx, ecx
    lea rdx, [rel buf]
    mov r8d, 0x20
    call write_two
    mov ecx, 3
    call note_two
    add rsp, 0x28
    ret

section .rdata
import_dir:
    dd RVA(ilt_kernel32), 0, 0, RVA(dll_kernel32), RVA(iat_kernel32)
    dd RVA(ilt_note), 0, 0, RVA(dll_note), RVA(iat_note)
    times 5 dd 0
import_dir_end:
    align 8, db 0
iat:
iat_kernel32:
__imp_VirtualProtect: dq RVA(hn_virtualprotect)
__imp_WriteFile:      dq RVA(hn_writefile)
    dq 0
iat_note:
__imp_Note:           dq RVA(hn_note)
    dq 0
iat_end:
ilt_kernel32: dq RVA(hn_virtualprotect), RVA(hn_writefile), 0
ilt_note: dq RVA(hn_note), 0
hn_virtualprotect: dw 0
    db 'VirtualProtect', 0
    align 2, db 0
hn_writefile: dw 0
    db 'WriteFile', 0
    align 2, db 0
hn_note: dw 0
    db 'Note', 0
    align 2, db 0
dll_kernel32: db 'KERNEL32.dll', 0
dll_note: db 'note.dll', 0

section .data
buf: times 0x20 db 0

%include "pe32_data_end.inc"
